use std::{borrow::Cow, cmp::Ordering, collections::HashMap};

use workflow_core::pyfmt::conv::{py_int_from_str, PyInt};

use super::{
    dimensions, get, item, job_key, key_error, mapping, number, object, parse_time, pynum,
    record_block, review_columns, string, text, token_total, type_error, unavailable, Num, Result,
    UtcTime, Value,
};
use crate::review_rounds::{
    self, RoundCounter, SOURCE_JOBS, SOURCE_WORKFLOW, STAGE_IMPLEMENTATION, STAGE_PLAN,
};

/// The groupings the telemetry command accepts.
pub const GROUPINGS: &[(&str, &[&str])] = &[
    ("role", &["role"]),
    ("model", &["model"]),
    ("role,model", &["role", "model"]),
    ("harness", &["harness"]),
    ("role,harness", &["role", "harness"]),
    ("role,harness,model", &["role", "harness", "model"]),
    ("action", &["action"]),
    ("stage", &["stage"]),
    ("stage,round", &["stage", "round"]),
    ("work_item,action", &["work_item_id", "action"]),
    ("review_mode", &["review_mode", "lowered"]),
];

const FIGURES: [&str; 6] = [
    "turns",
    "tokens",
    "cost_usd",
    "duration_api_ms",
    "job_seconds",
    "worker_seconds",
];

#[derive(Eq, Hash, PartialEq)]
enum KeyPart {
    None,
    Integer(String),
    Float(u64),
    Text(String),
    Other(String),
}

fn check_hashable(value: &Value, outer_type: Option<&str>, usage: &str) -> Result<()> {
    if matches!(value, Value::List(_) | Value::Dict(_)) {
        let kind = value.type_name();
        let outer = outer_type.unwrap_or(kind);
        return Err(type_error(format!(
            "cannot use '{outer}' as a {usage} (unhashable type: '{kind}')"
        )));
    }
    Ok(())
}

fn key_part(value: &Value) -> Result<KeyPart> {
    check_hashable(value, Some("tuple"), "dict key")?;
    Ok(match value {
        Value::None => KeyPart::None,
        Value::Bool(b) => KeyPart::Integer(i64::from(*b).to_string()),
        Value::Int(n) => KeyPart::Integer(n.clone()),
        Value::Float(x) if *x == 0.0 => KeyPart::Integer("0".into()),
        Value::Float(x) if x.is_finite() && x.fract() == 0.0 => KeyPart::Integer(format!("{x:.0}")),
        // Every NaN of a JSON document is one object in Python, so all of them are one key.
        Value::Float(x) => KeyPart::Float(x.to_bits()),
        Value::Str(s) => KeyPart::Text(s.clone()),
        _ => KeyPart::Other(value.py_str()?),
    })
}

fn check_plan_phase(observation: &Value) -> Result<()> {
    if text(get(observation, "governing_workflow_version")) != Some("1") {
        check_hashable(get(observation, "phase"), None, "set element")?;
    }
    Ok(())
}

struct RoundColumns<'a> {
    action: Option<&'a str>,
    stage: &'static str,
    number: Value,
    source: Option<&'static str>,
}

fn round_columns<'a>(records: &[&'a Value]) -> Result<HashMap<*const Value, RoundColumns<'a>>> {
    let mut ordered = Vec::new();
    for record in records.iter().copied().filter(|record| mapping(record)) {
        ordered.push((review_rounds::record_key(record)?, record));
    }
    ordered.sort_by(|(a, _), (b, _)| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.compare(&b.1).unwrap_or(Ordering::Equal))
            .then_with(|| a.2.cmp(&b.2))
    });
    let mut counters: HashMap<_, RoundCounter> = HashMap::new();
    let mut columns = HashMap::new();
    for (_, record) in ordered {
        let target = get(record, "target_repo");
        let work_item = get(record, "work_item_id");
        let counter = counters
            .entry((key_part(target)?, key_part(work_item)?))
            .or_default();
        if let Some(pre_state) = review_rounds::counted_pre_state(record, target, work_item) {
            check_plan_phase(pre_state)?;
            counter.observe(pre_state);
        }
        let protocol = get(record, "protocol");
        let action = text(get(protocol, "action_id"))
            .or_else(|| text(get(get(record, "review"), "action_id")));
        let stage = review_rounds::stage_of(action);
        let mut column = RoundColumns {
            action,
            stage,
            number: Value::None,
            source: None,
        };
        if matches!(stage, STAGE_PLAN | STAGE_IMPLEMENTATION) {
            let snapshot = get(get(protocol, "decision"), "snapshot");
            if let Some(stored) = review_rounds::stored_round(snapshot, stage) {
                column.number = stored.clone();
                column.source = Some(SOURCE_WORKFLOW);
            } else {
                if stage == STAGE_PLAN {
                    check_plan_phase(snapshot)?;
                }
                column.number = count_value(counter.count(stage, snapshot));
                column.source = Some(SOURCE_JOBS);
            }
        }
        columns.insert(std::ptr::from_ref(record), column);
    }
    Ok(columns)
}

/// Formats a round with a suffix for a count based on job records.
pub fn round_label(round_number: &Value, source: &Value) -> Result<Option<String>> {
    if *round_number == Value::None {
        return Ok(None);
    }
    let label = round_number.py_str()?;
    Ok(Some(if text(source) == Some(SOURCE_JOBS) {
        label + "~"
    } else {
        label
    }))
}

/// Filters applied to the telemetry table.
#[derive(Default)]
pub struct RowFilters<'a> {
    pub work_item: Option<&'a Value>,
    pub run: Option<&'a Value>,
    pub since: Option<UtcTime>,
    pub target_repo: Option<&'a Value>,
}

/// Builds rows for worker and external review jobs, oldest first.
pub fn rows<'a>(
    records: impl IntoIterator<Item = &'a Value>,
    filters: RowFilters<'_>,
) -> Result<Vec<Value>> {
    let records: Vec<_> = records.into_iter().collect();
    let columns = round_columns(&records)?;
    let fallback = RoundColumns {
        action: None,
        stage: review_rounds::STAGE_NONE,
        number: Value::None,
        source: None,
    };
    let mut selected = Vec::new();
    for record in records.iter().copied() {
        if !(super::is_worker_job(record)? || super::is_courier_job(record)?) {
            continue;
        }
        if [
            ("work_item_id", filters.work_item),
            ("run_id", filters.run),
            ("target_repo", filters.target_repo),
        ]
        .iter()
        .any(|(key, expected)| expected.is_some_and(|v| *v != Value::None && get(record, key) != v))
            || filters.since.is_some_and(|since| {
                parse_time(get(record, "created_at")).is_none_or(|created| created < since)
            })
        {
            continue;
        }
        let block = match record_block(record)? {
            Value::None => Value::Dict(Vec::new()),
            block => block,
        };
        let route = dimensions(record)?;
        let (mode, lowered) = review_columns(record)?;
        let column = columns
            .get(&std::ptr::from_ref(record))
            .unwrap_or(&fallback);
        let field = |key| block.get(key).unwrap_or_else(|| get(&route, key)).clone();
        selected.push(object([
            ("job_id", get(record, "job_id").clone()),
            ("created_at", get(record, "created_at").clone()),
            ("status", get(record, "status").clone()),
            ("target_repo", get(record, "target_repo").clone()),
            ("work_item_id", get(record, "work_item_id").clone()),
            ("run_id", get(record, "run_id").clone()),
            ("role", field("role")),
            ("model", field("model")),
            ("harness", field("harness")),
            ("action", string(column.action)),
            ("stage", string(Some(column.stage))),
            ("round", column.number.clone()),
            ("round_source", string(column.source)),
            ("review_mode", string(mode)),
            ("lowered", Value::Bool(lowered)),
            ("derived", Value::Bool(get(&block, "derived").truthy())),
            ("unavailable", Value::Bool(unavailable(&block))),
            ("telemetry", block),
        ]));
    }
    let mut ordered = selected
        .into_iter()
        .map(|row| Ok((job_key(&row)?, row)))
        .collect::<Result<Vec<_>>>()?;
    ordered.sort_by(|(a, _), (b, _)| a.cmp(b));
    Ok(ordered.into_iter().map(|(_, row)| row).collect())
}

fn count_value(n: usize) -> Value {
    Value::Int(n.to_string())
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum GroupOrder {
    Text(String),
    Round(Option<(PyInt, bool)>),
}

fn group_order(key: &str, value: &Value) -> Result<GroupOrder> {
    if key != "round" {
        return Ok(GroupOrder::Text(value.py_str()?));
    }
    let order = text(value)
        .map(|label| -> Result<_> {
            Ok((
                py_int_from_str(label.trim_end_matches('~'))?,
                label.ends_with('~'),
            ))
        })
        .transpose()?;
    Ok(GroupOrder::Round(order))
}

fn grouping(by: &Value) -> Result<&'static [&'static str]> {
    if !by.truthy() {
        return Ok(&[]);
    }
    check_hashable(by, None, "dict key")?;
    GROUPINGS
        .iter()
        .find(|(name, _)| Some(*name) == text(by))
        .map(|(_, keys)| *keys)
        .ok_or(key_error(by)?)
}

fn mean(total: &Num, count: usize) -> Result<f64> {
    match u32::try_from(count) {
        Ok(count) => total.div(count),
        Err(_) => Ok(total.to_f64()? / count as f64),
    }
}

fn totals(rows: &[&Value], name: &str) -> Result<Value> {
    let mut values = Vec::new();
    for row in rows {
        if item(row, "unavailable")?.truthy() {
            continue;
        }
        let block = item(row, "telemetry")?;
        let n = if name == "tokens" {
            number(&token_total(block)?)
        } else {
            super::require_mapping(block)?;
            number(get(block, name))
        };
        values.extend(n);
    }
    let (total, average) = if values.is_empty() {
        (Value::None, Value::None)
    } else {
        let total = pynum::sum(&values)?;
        let average = mean(&total, values.len())?;
        (total.into(), Value::Float(average))
    };
    Ok(object([
        ("total", total),
        ("mean", average),
        ("jobs", count_value(values.len())),
    ]))
}

/// Groups rows and calculates totals and per-job means.
pub fn groups(selected: &[Value], by: &Value) -> Result<Vec<Value>> {
    let keys = grouping(by)?;
    let mut indices = HashMap::new();
    let mut buckets: Vec<(Vec<Value>, Vec<&Value>)> = Vec::new();
    for row in selected {
        let values = keys
            .iter()
            .map(|key| {
                super::require_mapping(row)?;
                if *key == "round" {
                    Ok(Cow::Owned(
                        round_label(get(row, "round"), get(row, "round_source"))?
                            .map_or(Value::None, Value::Str),
                    ))
                } else {
                    Ok(Cow::Borrowed(get(row, key)))
                }
            })
            .collect::<Result<Vec<_>>>()?;
        let tuple = values
            .iter()
            .map(|value| key_part(value))
            .collect::<Result<Vec<_>>>()?;
        let index = *indices.entry(tuple).or_insert(buckets.len());
        if let Some((_, members)) = buckets.get_mut(index) {
            members.push(row);
        } else {
            buckets.push((values.into_iter().map(Cow::into_owned).collect(), vec![row]));
        }
    }
    let mut ordered = buckets
        .into_iter()
        .map(|(values, members)| {
            let order = keys
                .iter()
                .zip(&values)
                .map(|(key, value)| group_order(key, value))
                .collect::<Result<Vec<_>>>()?;
            Ok((order, values, members))
        })
        .collect::<Result<Vec<_>>>()?;
    ordered.sort_by(|(a, ..), (b, ..)| a.cmp(b));
    let mut result = Vec::new();
    for (_, values, members) in ordered {
        let key = Value::Dict(
            keys.iter()
                .zip(values)
                .map(|(key, value)| ((*key).into(), value))
                .collect(),
        );
        let mut missing = 0;
        for row in &members {
            missing += usize::from(item(row, "unavailable")?.truthy());
        }
        let mut fields = vec![
            ("key".into(), key),
            ("jobs".into(), count_value(members.len())),
            ("telemetry_unavailable".into(), count_value(missing)),
        ];
        for name in FIGURES {
            fields.push((name.into(), totals(&members, name)?));
        }
        result.push(Value::Dict(fields));
    }
    Ok(result)
}

fn figure_text(
    group: &Value,
    name: &str,
    format: impl Fn(&Value) -> Result<String>,
) -> Result<String> {
    let figure = item(group, name)?;
    let total = item(figure, "total")?;
    if *total == Value::None {
        return Ok("-".into());
    }
    Ok(format!(
        "{} (mean {})",
        format(total)?,
        format(item(figure, "mean")?)?
    ))
}

fn fixed(value: &Value, precision: usize) -> Result<String> {
    if matches!(value, Value::Str(_)) {
        return Err(workflow_core::errors::WorkflowError::builtin(
            "ValueError",
            "Unknown format code 'f' for object of type 'str'",
        ));
    }
    let n = Num::from_value(value).ok_or_else(|| {
        type_error(format!(
            "unsupported format string passed to {}.__format__",
            value.type_name()
        ))
    })?;
    Ok(pynum::format_fixed_grouped(n.to_f64()?, precision))
}

fn group_label(key: &Value) -> Result<String> {
    let Value::Dict(fields) = key else {
        return Err(workflow_core::errors::WorkflowError::builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'items'", key.type_name()),
        ));
    };
    let mut labels = Vec::new();
    for (key, value) in fields {
        let label = if key == "work_item_id" {
            "work_item"
        } else {
            key
        };
        let shown = if *value == Value::None {
            match key.as_str() {
                "role" | "action" | "round" | "work_item_id" | "review_mode" => "none".into(),
                "model" => "inherit".into(),
                _ => return Err(key_error(&Value::Str(key.clone()))?),
            }
        } else {
            value.py_str()?
        };
        labels.push(format!("{label}={shown}"));
    }
    Ok(if labels.is_empty() {
        "all jobs".into()
    } else {
        labels.join(", ")
    })
}

/// Formats group totals and means for terminal output.
pub fn render_text(grouped: &[Value], by: &Value, job_count: &Value) -> Result<Vec<String>> {
    let mut header = format!("jobs: {}", job_count.py_str()?);
    if by.truthy() {
        header.push_str(&format!(", grouped by {}", by.py_str()?));
    }
    let mut lines = vec![header];
    for group in grouped {
        lines.push(format!(
            "{}: {} job(s), telemetry unavailable {}",
            group_label(item(group, "key")?)?,
            item(group, "jobs")?.py_str()?,
            item(group, "telemetry_unavailable")?.py_str()?,
        ));
        for (name, label) in FIGURES.into_iter().zip([
            "turns",
            "tokens",
            "cost",
            "API time",
            "job wall time",
            "worker wall time",
        ]) {
            let shown = figure_text(group, name, |value| match name {
                "cost_usd" => Ok(format!("${}", fixed(value, 2)?)),
                "duration_api_ms" => {
                    let n = Num::from_value(value).ok_or_else(|| {
                        type_error(format!(
                            "unsupported operand type(s) for /: '{}' and 'int'",
                            value.type_name()
                        ))
                    })?;
                    Ok(format!(
                        "{} s",
                        pynum::format_fixed_grouped(n.div(1000)?, 0)
                    ))
                }
                "job_seconds" | "worker_seconds" => Ok(format!("{} s", fixed(value, 0)?)),
                _ => fixed(value, 0),
            })?;
            lines.push(format!("  {label} {shown}"));
        }
    }
    Ok(lines)
}
