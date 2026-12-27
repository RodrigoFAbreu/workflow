//! Maintains reservations and decides whether a job fits its budget.

use std::{cmp::Ordering, collections::HashSet, path::Path};

use super::{readings::compare, *};
use crate::{
    pynum::{self, Num},
    runtime::{self, Raised},
};

pub(crate) type Event = (&'static str, Value);

fn number(value: &Value) -> Result<Num> {
    Num::from_value(value).ok_or_else(|| {
        type_error(format!(
            "float() argument must be a string or a real number, not '{}'",
            value.type_name()
        ))
    })
}

fn arithmetic(a: &Value, b: &Value, op: &str) -> Result<(Num, Num)> {
    Num::from_value(a).zip(Num::from_value(b)).ok_or_else(|| {
        type_error(format!(
            "unsupported operand type(s) for {op}: '{}' and '{}'",
            a.type_name(),
            b.type_name()
        ))
    })
}

fn add(a: &Value, b: &Value) -> Result<Value> {
    let (a, b) = arithmetic(a, b, "+")?;
    Ok(a.add(&b)?.into())
}

fn elapsed(a: &Value, b: &Value) -> Result<Value> {
    let (a, b) = arithmetic(a, b, "-")?;
    Ok(match (&a, &b) {
        (Num::Int(_), Num::Int(_)) => a.add(&b.mul(&Num::from(-1))?)?.into(),
        _ => Value::Float(a.to_f64()? - b.to_f64()?),
    })
}

fn gt(a: &Value, b: &Value) -> Result<bool> {
    Ok(compare(a, b, ">")? == Some(Ordering::Greater))
}

fn le(a: &Value, b: &Value) -> Result<bool> {
    Ok(matches!(
        compare(a, b, "<=")?,
        Some(Ordering::Less | Ordering::Equal)
    ))
}

fn ge(a: &Value, b: &Value) -> Result<bool> {
    Ok(matches!(
        compare(a, b, ">=")?,
        Some(Ordering::Greater | Ordering::Equal)
    ))
}

fn dict(value: &Value) -> Result<&Pairs> {
    match value {
        Value::Dict(items) => Ok(items),
        _ => Err(WorkflowError::builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'items'", value.type_name()),
        )),
    }
}

fn dict_mut(value: &mut Value) -> Result<&mut Pairs> {
    match value {
        Value::Dict(items) => Ok(items),
        _ => Err(type_error(format!(
            "'{}' object does not support item assignment",
            value.type_name()
        ))),
    }
}

fn key_error(key: &str) -> WorkflowError {
    WorkflowError::builtin("KeyError", py_repr_str(key))
}

fn edit<'a>(value: &'a mut Value, key: &str) -> Result<&'a mut Value> {
    dict_mut(value)?
        .iter_mut()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
        .ok_or_else(|| key_error(key))
}

fn default_entry<'a>(
    items: &'a mut Pairs,
    key: &str,
    default: impl FnOnce() -> Value,
) -> &'a mut Value {
    let i = items.iter().position(|(k, _)| k == key).unwrap_or_else(|| {
        items.push((key.to_owned(), default()));
        items.len() - 1
    });
    &mut items[i].1
}

fn remove(items: &mut Pairs, key: &str) -> Result<Value> {
    let i = items
        .iter()
        .position(|(k, _)| k == key)
        .ok_or_else(|| key_error(key))?;
    Ok(items.remove(i).1)
}

fn get<'a>(value: &'a Value, key: &str, default: &'a Value) -> Result<&'a Value> {
    require_get(value)?;
    Ok(value.get(key).unwrap_or(default))
}

fn optional_key(value: &Value) -> Result<Option<&str>> {
    if !value.truthy() {
        return Ok(None);
    }
    match value {
        Value::Str(key) => Ok(Some(key)),
        _ => Err(type_error("expected a string key")),
    }
}

fn key(value: &Value) -> Result<&str> {
    match value {
        Value::Str(key) => Ok(key),
        _ => Err(type_error("expected a string key")),
    }
}

fn list(value: &Value) -> Result<&[Value]> {
    match value {
        Value::List(items) => Ok(items),
        _ => Err(type_error(format!(
            "'{}' object is not iterable",
            value.type_name()
        ))),
    }
}

fn window_step(window: &str) -> Result<Value> {
    WINDOW_SECONDS
        .iter()
        .find(|(key, _)| *key == window)
        .map(|(_, seconds)| Value::int(*seconds))
        .ok_or_else(|| key_error(window))
}

/// Copies the stored readings for one provider.
pub(crate) fn current_readings(record: &Value, provider: &str) -> Result<Value> {
    let readings = index(record, "readings")?;
    let empty = Value::Dict(Vec::new());
    let readings = get(readings, provider, &empty)?;
    dict(readings)?;
    Ok(readings.clone())
}

/// Stores eligible readings in their provider and window order.
pub(crate) fn merge_into(record: &mut Value, readings: &[Value]) -> Result<()> {
    for reading in readings {
        if !is_percent(index(reading, "percent")?) {
            continue;
        }
        let provider = key(index(reading, "provider")?)?;
        let providers = dict_mut(edit(record, "readings")?)?;
        let windows = default_entry(providers, provider, || Value::Dict(Vec::new()));
        let window = key(index(reading, "window")?)?;
        let winner = merge_reading(get(windows, window, &Value::None)?, reading)?;
        set(dict_mut(windows)?, window, winner);
    }
    Ok(())
}

/// Merges readings under the usage lock and returns the stored readings.
pub(crate) fn record_reading(
    root: &Path,
    readings: &[Value],
) -> std::result::Result<Value, Raised> {
    let _lock = runtime::usage_lock(root)?;
    let mut record = load_record(root)?;
    merge_into(&mut record, readings)?;
    save(root, &record)?;
    Ok(index(&record, "readings")?.clone())
}

/// Finds the start and reset time of the window current at now.
pub(crate) fn new_window(
    record: &Value,
    provider: &str,
    window: &str,
    old_reset: &Value,
    now: &Value,
) -> Result<(Value, Value)> {
    let empty = Value::Dict(Vec::new());
    let windows = get(index(record, "readings")?, provider, &empty)?;
    let reading = get(windows, window, &Value::None)?;
    if !matches!(reading, Value::None) {
        let reset = index(reading, "resets_at")?;
        if gt(reset, now)? {
            return Ok((index(reading, "percent")?.clone(), reset.clone()));
        }
    }
    let mut reset = old_reset.clone();
    if !matches!(reset, Value::None) {
        let step = window_step(window)?;
        while le(&reset, now)? {
            reset = add(&reset, &step)?;
        }
    }
    Ok((Value::Float(0.0), reset))
}

/// Re-bases each expired component and counts the rollover once.
pub(crate) fn roll_over(record: &Value, reservation: &mut Value, now: &Value) -> Result<()> {
    let mut rolled = false;
    for window in WINDOWS {
        let reset = index(index(reservation, window)?, "window_resets_at")?;
        if !matches!(reset, Value::None) && le(reset, now)? {
            let provider = key(index(reservation, "provider")?)?;
            let (start, reset) = new_window(record, provider, window, reset, now)?;
            let component = dict_mut(edit(reservation, window)?)?;
            set(component, "start", start);
            set(component, "window_resets_at", reset);
            rolled = true;
        }
    }
    if rolled {
        let count = add(
            reservation.get("rolled_over").unwrap_or(&Value::int(0)),
            &Value::int(1),
        )?;
        set(dict_mut(reservation)?, "rolled_over", count);
    }
    Ok(())
}

fn spend_mut<'a>(record: &'a mut Value, scope: &str) -> Result<&'a mut Pairs> {
    dict_mut(edit(edit(record, "spend")?, scope)?)
}

fn run_entry<'a>(
    record: &'a mut Value,
    provider: &str,
    run: &str,
    now: &Value,
) -> Result<&'a mut Pairs> {
    let providers = spend_mut(record, "run")?;
    let runs = dict_mut(default_entry(providers, provider, || {
        Value::Dict(Vec::new())
    }))?;
    dict_mut(default_entry(runs, run, || {
        obj([("charged", Value::Float(0.0)), ("updated_at", now.clone())])
    }))
}

/// Updates a run's retention time, creating the entry if needed.
pub(crate) fn touch_run(
    record: &mut Value,
    provider: &str,
    run_id: &Value,
    now: &Value,
) -> Result<()> {
    if let Some(run) = optional_key(run_id)? {
        let entry = run_entry(record, provider, run, now)?;
        set(entry, "updated_at", now.clone());
    }
    Ok(())
}

/// Returns live and lapsed reservations in section order.
pub(crate) fn all_reservations(record: &Value) -> Result<impl Iterator<Item = &Value>> {
    let live = dict(index(record, "reservations")?)?;
    let lapsed = dict(index(record, "lapsed")?)?;
    Ok(live
        .iter()
        .chain(lapsed)
        .map(|(_, reservation)| reservation))
}

/// Returns the named runs that still have a reservation.
pub(crate) fn outstanding_run_ids(record: &Value, provider: &str) -> Result<HashSet<String>> {
    let mut runs = HashSet::new();
    for reservation in all_reservations(record)? {
        if index(reservation, "provider")? == &text(provider) {
            if let Some(run) = optional_key(field(reservation, "run_id"))? {
                runs.insert(run.to_owned());
            }
        }
    }
    Ok(runs)
}

/// Adds a charge to the run regardless of the window.
pub(crate) fn charge_run(
    record: &mut Value,
    provider: &str,
    run_id: &Value,
    amount: &Value,
    now: &Value,
) -> Result<()> {
    if let Some(run) = optional_key(run_id)? {
        let entry = run_entry(record, provider, run, now)?;
        let current = entry
            .iter()
            .find(|(key, _)| key == "charged")
            .map(|(_, value)| value)
            .ok_or_else(|| key_error("charged"))?;
        let charged = add(current, amount)?;
        set(entry, "charged", charged);
        set(entry, "updated_at", now.clone());
    }
    Ok(())
}

/// Charges the current repository window or replaces it with a newer one.
pub(crate) fn charge_repository(
    record: &mut Value,
    provider: &str,
    repository: &Value,
    reset: &Value,
    amount: &Value,
    now: &Value,
) -> Result<()> {
    let Some(repository) = optional_key(repository)? else {
        return Ok(());
    };
    let next;
    let reset = if matches!(reset, Value::None) {
        next = add(now, &window_step(FIVE_HOUR)?)?;
        &next
    } else {
        reset
    };
    let providers = spend_mut(record, "repository")?;
    let totals = dict_mut(default_entry(providers, provider, || {
        Value::Dict(Vec::new())
    }))?;
    let replacement = || {
        obj([
            ("window_resets_at", reset.clone()),
            ("charged", amount.clone()),
        ])
    };
    let current = totals
        .iter_mut()
        .find(|(key, _)| key == repository)
        .map(|(_, value)| value);
    if let Some(current) = current.filter(|value| !matches!(value, Value::None)) {
        let old_reset = index(current, "window_resets_at")?;
        if !le(old_reset, now)? {
            if same_window(old_reset, reset)? {
                let charged = add(index(current, "charged")?, amount)?;
                let reset = if gt(reset, old_reset)? {
                    reset
                } else {
                    old_reset
                }
                .clone();
                let entries = dict_mut(current)?;
                set(entries, "charged", charged);
                set(entries, "window_resets_at", reset);
            } else if gt(reset, old_reset)? {
                *current = replacement();
            }
            return Ok(());
        }
    }
    if gt(reset, now)? {
        set(totals, repository, replacement());
    }
    Ok(())
}

/// Adds an entry to the ledger before retention is applied.
pub(crate) fn append_ledger(record: &mut Value, entry: Value) -> Result<()> {
    let ledger = edit(record, "ledger")?;
    let Value::List(items) = ledger else {
        return Err(WorkflowError::builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'append'", ledger.type_name()),
        ));
    };
    items.push(entry);
    Ok(())
}

pub(crate) struct LedgerDelta<'a> {
    pub(crate) end_resets: &'a Value,
    pub(crate) five_hour: &'a Value,
    pub(crate) weekly: &'a Value,
    pub(crate) after_five: &'a Value,
    pub(crate) after_weekly: &'a Value,
    pub(crate) charged: &'a Value,
    pub(crate) delta: &'a Value,
}

/// Builds a ledger entry in record order.
pub(crate) fn ledger_entry(
    token: &Value,
    reservation: &Value,
    now: &Value,
    delta: LedgerDelta<'_>,
) -> Result<Value> {
    let empty = Value::Dict(Vec::new());
    let baseline = get(reservation, "baseline", &empty)?;
    Ok(obj([
        ("id", token.clone()),
        ("provider", index(reservation, "provider")?.clone()),
        ("role", field(reservation, "role").clone()),
        ("model", field(reservation, "model").clone()),
        ("repository", field(reservation, "repository").clone()),
        ("run_id", field(reservation, "run_id").clone()),
        ("started_at", index(reservation, "created_at")?.clone()),
        ("finished_at", now.clone()),
        (
            "start_window_resets_at",
            get(
                get(baseline, FIVE_HOUR, &empty)?,
                "window_resets_at",
                &Value::None,
            )?
            .clone(),
        ),
        ("end_window_resets_at", delta.end_resets.clone()),
        ("five_hour", delta.five_hour.clone()),
        ("weekly", delta.weekly.clone()),
        ("five_hour_after_reset", delta.after_five.clone()),
        ("weekly_after_reset", delta.after_weekly.clone()),
        (
            "reserved_five_hour",
            index(index(reservation, FIVE_HOUR)?, "amount")?.clone(),
        ),
        (
            "reserved_weekly",
            index(index(reservation, WEEKLY)?, "amount")?.clone(),
        ),
        ("charged", delta.charged.clone()),
        ("delta", delta.delta.clone()),
    ]))
}

fn lapse_event(reservation: &Value, token: &str, reason: &str) -> Result<Value> {
    Ok(obj([
        ("provider", index(reservation, "provider")?.clone()),
        ("token", text(token)),
        ("repository", field(reservation, "repository").clone()),
        ("run_id", field(reservation, "run_id").clone()),
        ("reason", text(reason)),
    ]))
}

fn keys(value: &Value) -> Result<Vec<String>> {
    Ok(dict(value)?.iter().map(|(key, _)| key.clone()).collect())
}

/// Rolls over reservations, expires leases, charges abandoned work and prunes old entries.
pub(crate) fn maintain(record: &mut Value, now: &Value) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    // Only the readings are needed while editing a live reservation.
    let tokens = keys(index(record, "reservations")?)?;
    let readings = Value::Dict(
        record
            .get("readings")
            .map(|value| ("readings".into(), value.clone()))
            .into_iter()
            .collect(),
    );
    for token in tokens {
        let live = edit(record, "reservations")?;
        let reservation = edit(live, &token)?;
        roll_over(&readings, reservation, now)?;
        let expires = index(reservation, "expires_at")?;
        if le(expires, now)? {
            let expires = expires.clone();
            let mut lapsed = remove(dict_mut(live)?, &token)?;
            let entries = dict_mut(&mut lapsed)?;
            set(entries, "reason", text("expired"));
            set(entries, "lapsed_at", expires);
            let fields = lapse_event(&lapsed, &token, "expired")?;
            set(dict_mut(edit(record, "lapsed")?)?, &token, lapsed);
            events.push(("usage_reservation_expired", fields));
        }
    }
    for token in keys(index(record, "lapsed")?)? {
        let entries = edit(record, "lapsed")?;
        let lapsed = index(entries, &token)?;
        if ge(
            &elapsed(now, index(lapsed, "lapsed_at")?)?,
            &Value::int(ABANDON_AFTER_SECONDS),
        )? {
            let amount = index(index(lapsed, FIVE_HOUR)?, "amount")?.clone();
            let lapsed = remove(dict_mut(entries)?, &token)?;
            let provider = key(index(&lapsed, "provider")?)?;
            charge_run(record, provider, field(&lapsed, "run_id"), &amount, now)?;
            charge_repository(
                record,
                provider,
                field(&lapsed, "repository"),
                index(index(&lapsed, FIVE_HOUR)?, "window_resets_at")?,
                &amount,
                now,
            )?;
            set(dict_mut(edit(record, "settled")?)?, &token, now.clone());
            let entry = ledger_entry(
                &text(&token),
                &lapsed,
                now,
                LedgerDelta {
                    end_resets: &Value::None,
                    five_hour: &Value::None,
                    weekly: &Value::None,
                    after_five: &Value::None,
                    after_weekly: &Value::None,
                    charged: &amount,
                    delta: &text("abandoned"),
                },
            )?;
            append_ledger(record, entry)?;
            events.push((
                "usage_reservation_abandoned",
                lapse_event(&lapsed, &token, "abandoned")?,
            ));
        }
    }
    prune(record, now)?;
    Ok(events)
}

/// Retains charges, ledger entries and settlements through their age limits.
pub(crate) fn prune(record: &mut Value, now: &Value) -> Result<()> {
    let mut ledger = Vec::new();
    for entry in list(index(record, "ledger")?)? {
        if le(
            &elapsed(now, index(entry, "finished_at")?)?,
            &Value::int(LEDGER_MAX_AGE_SECONDS),
        )? {
            ledger.push(entry.clone());
        }
    }
    ledger.drain(..ledger.len().saturating_sub(LEDGER_MAX_ENTRIES));
    *edit(record, "ledger")? = Value::List(ledger);
    let mut settled = Vec::new();
    for (token, at) in dict(index(record, "settled")?)? {
        if le(&elapsed(now, at)?, &Value::int(SETTLED_MAX_AGE_SECONDS))? {
            settled.push((token.clone(), at.clone()));
        }
    }
    *edit(record, "settled")? = Value::Dict(settled);
    for provider in keys(index(index(record, "spend")?, "run")?)? {
        let outstanding = outstanding_run_ids(record, &provider)?;
        let providers = edit(edit(record, "spend")?, "run")?;
        let runs = edit(providers, &provider)?;
        for run in keys(runs)? {
            let entry = index(runs, &run)?;
            if !outstanding.contains(&run)
                && gt(
                    &elapsed(now, index(entry, "updated_at")?)?,
                    &Value::int(RUN_SPEND_MAX_AGE_SECONDS),
                )?
            {
                remove(dict_mut(runs)?, &run)?;
            }
        }
        if dict(runs)?.is_empty() {
            remove(dict_mut(providers)?, &provider)?;
        }
    }
    let providers = edit(edit(record, "spend")?, "repository")?;
    for provider in keys(providers)? {
        let repos = edit(providers, &provider)?;
        for repository in keys(repos)? {
            if le(index(index(repos, &repository)?, "window_resets_at")?, now)? {
                remove(dict_mut(repos)?, &repository)?;
            }
        }
        if dict(repos)?.is_empty() {
            remove(dict_mut(providers)?, &provider)?;
        }
    }
    Ok(())
}

/// Averages the last measured samples for each window independently.
pub(crate) fn forecast(
    record: &Value,
    provider: &str,
    role: &Value,
    model: &Value,
    limits: &Limits,
) -> Result<[Value; 2]> {
    let mut matching = Vec::new();
    for entry in list(index(record, "ledger")?)? {
        if index(entry, "provider")? == &text(provider)
            && field(entry, "role") == role
            && field(entry, "model") == model
        {
            matching.push(entry);
        }
    }
    let mean = |window, default: &Value| -> Result<Value> {
        let figures: Vec<_> = matching
            .iter()
            .rev()
            .map(|entry| field(entry, window))
            .filter(|value| !matches!(value, Value::None))
            .take(FORECAST_SAMPLE)
            .collect();
        if figures.is_empty() {
            let value = match default {
                Value::Str(raw) => pynum::float_from_str(raw),
                _ => number(default)?.to_f64(),
            }?;
            Ok(Value::Float(value))
        } else {
            let figures = figures
                .into_iter()
                .rev()
                .map(number)
                .collect::<Result<Vec<_>>>()?;
            Ok(Value::Float(pynum::fmean(&figures)?))
        }
    };
    Ok([
        mean(FIVE_HOUR, &limits.default_job_percent)?,
        mean(WEEKLY, &limits.default_job_weekly_percent)?,
    ])
}

fn spend_entry<'a>(
    record: &'a Value,
    scope: &str,
    provider: &str,
    name: &str,
) -> Result<Option<&'a Value>> {
    let entries = index(index(record, "spend")?, scope)?;
    require_get(entries)?;
    let Some(provider) = entries.get(provider) else {
        return Ok(None);
    };
    require_get(provider)?;
    Ok(provider.get(name))
}

/// Returns the amount charged to a named run.
pub(crate) fn run_spent(record: &Value, provider: &str, run_id: &Value) -> Result<Value> {
    if let Some(run) = optional_key(run_id)? {
        if let Some(entry) = spend_entry(record, "run", provider, run)? {
            require_get(entry)?;
            return Ok(entry.get("charged").cloned().unwrap_or(Value::Float(0.0)));
        }
    }
    Ok(Value::Float(0.0))
}

fn current_repository<'a>(
    record: &'a Value,
    provider: &str,
    repository: &Value,
    now: &Value,
) -> Result<Option<&'a Value>> {
    if let Some(repository) = optional_key(repository)? {
        if let Some(entry) = spend_entry(record, "repository", provider, repository)? {
            if !matches!(entry, Value::None) && !le(index(entry, "window_resets_at")?, now)? {
                return Ok(Some(entry));
            }
        }
    }
    Ok(None)
}

/// Returns the repository's charges in its current window.
pub(crate) fn repository_spent(
    record: &Value,
    provider: &str,
    repository: &Value,
    now: &Value,
) -> Result<Value> {
    match current_repository(record, provider, repository, now)? {
        Some(entry) => index(entry, "charged").cloned(),
        None => Ok(Value::Float(0.0)),
    }
}

/// Returns the reset of the repository's current spend window.
pub(crate) fn repository_window_resets_at(
    record: &Value,
    provider: &str,
    repository: &Value,
    now: &Value,
) -> Result<Value> {
    match current_repository(record, provider, repository, now)? {
        Some(entry) => index(entry, "window_resets_at").cloned(),
        None => Ok(Value::None),
    }
}

fn sum_amounts(reservations: impl IntoIterator<Item = Result<Num>>) -> Result<Value> {
    let figures = reservations.into_iter().collect::<Result<Vec<_>>>()?;
    Ok(pynum::sum(&figures)?.into())
}

fn amount_in(reservation: &Value, window: &str) -> Result<Num> {
    let amount = index(index(reservation, window)?, "amount")?;
    Ok(arithmetic(&Value::int(0), amount, "+")?.1)
}

/// Sums live and lapsed forecasts for a named run.
pub(crate) fn run_outstanding(record: &Value, provider: &str, run_id: &Value) -> Result<Value> {
    if !run_id.truthy() {
        return Ok(Value::Float(0.0));
    }
    let provider = text(provider);
    sum_amounts(all_reservations(record)?.filter_map(|reservation| {
        match index(reservation, "provider") {
            Ok(p) if p == &provider && field(reservation, "run_id") == run_id => {
                Some(amount_in(reservation, FIVE_HOUR))
            }
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        }
    }))
}

/// Adds the live and lapsed forecasts for the repository's current window.
pub(crate) fn repository_outstanding(
    record: &Value,
    provider: &str,
    repository: &Value,
    now: &Value,
) -> Result<Value> {
    let mut total = Value::Float(0.0);
    if repository.truthy() {
        let provider = text(provider);
        for reservation in all_reservations(record)? {
            if index(reservation, "provider")? != &provider
                || field(reservation, "repository") != repository
            {
                continue;
            }
            let component = index(reservation, FIVE_HOUR)?;
            let reset = index(component, "window_resets_at")?;
            if matches!(reset, Value::None) || gt(reset, now)? {
                total = add(&total, index(component, "amount")?)?;
            }
        }
    }
    Ok(total)
}

/// A refusal to start a job, with its wait time or cap details.
pub(crate) struct Hold {
    pub(crate) provider: String,
    pub(crate) window: &'static str,
    pub(crate) percent: Value,
    pub(crate) forecast: Value,
    pub(crate) resume_at: Value,
    pub(crate) reason: String,
    pub(crate) waitable: bool,
    pub(crate) resets_at: Value,
    pub(crate) outstanding: bool,
}

pub(crate) enum Decision {
    Go,
    Hold(Hold),
}

pub(crate) struct Evaluation<'a> {
    pub(crate) provider: &'a str,
    pub(crate) readings: &'a Value,
    pub(crate) reservations: &'a [Value],
    pub(crate) settings: &'a Limits,
    pub(crate) forecast: [&'a Value; 2],
    pub(crate) run_spent: &'a Value,
    pub(crate) run_outstanding: &'a Value,
    pub(crate) repository_spent: &'a Value,
    pub(crate) repository_outstanding: &'a Value,
    pub(crate) now: &'a Value,
    pub(crate) notes: Option<&'a mut Vec<Value>>,
    pub(crate) run_named: bool,
    pub(crate) repository_named: bool,
    pub(crate) repository_window_resets_at: &'a Value,
}

/// Names a window in a hold reason.
pub(crate) fn label(window: &str) -> &'static str {
    if window == FIVE_HOUR {
        "five-hour"
    } else {
        "weekly"
    }
}

fn fixed(value: &Value) -> Result<String> {
    Ok(pynum::format_fixed(number(value)?.to_f64()?, 0))
}

fn string(value: &Value) -> Result<String> {
    match value {
        Value::Str(text) => Ok(text.clone()),
        _ => value.py_repr(),
    }
}

/// Evaluates caps and windows, keeping the first hold when reset times tie.
pub(crate) fn evaluate(input: Evaluation<'_>) -> Result<Decision> {
    let Evaluation {
        provider,
        readings,
        reservations,
        settings,
        forecast: [five, weekly],
        run_spent,
        run_outstanding,
        repository_spent,
        repository_outstanding,
        now,
        mut notes,
        run_named,
        repository_named,
        repository_window_resets_at,
    } = input;
    let reserved_five = sum_amounts(reservations.iter().map(|r| amount_in(r, FIVE_HOUR)))?;
    let reserved_weekly = sum_amounts(reservations.iter().map(|r| amount_in(r, WEEKLY)))?;
    let mut cap_hold = None;
    for (scope, window, cap, spent, outstanding, named) in [
        (
            "run",
            "run_cap",
            &settings.run_cap_percent,
            run_spent,
            run_outstanding,
            run_named,
        ),
        (
            "repository",
            "repository_cap",
            &settings.repository_cap_percent,
            repository_spent,
            repository_outstanding,
            repository_named,
        ),
    ] {
        if !named || matches!(cap, Value::None) {
            continue;
        }
        let subtotal = add(spent, outstanding)?;
        if gt(&add(&subtotal, five)?, cap)? {
            let reason = format!(
                "the {scope}'s {provider} spend {}% + outstanding {}% + forecast {}% exceeds the {scope} cap {}%",
                fixed(spent)?, fixed(outstanding)?, fixed(five)?, string(cap)?,
            );
            let resets_at = if window == "repository_cap" {
                let reading = get(readings, FIVE_HOUR, &Value::None)?;
                if reading.truthy() {
                    index(reading, "resets_at")?
                } else {
                    repository_window_resets_at
                }
            } else {
                &Value::None
            };
            let hold = Hold {
                provider: provider.to_owned(),
                window,
                percent: subtotal,
                forecast: five.clone(),
                resume_at: Value::None,
                reason,
                waitable: false,
                resets_at: resets_at.clone(),
                outstanding: gt(outstanding, &Value::int(0))?,
            };
            cap_hold.get_or_insert(hold);
        }
    }
    if let Some(hold) = cap_hold {
        return Ok(Decision::Hold(hold));
    }

    let mut timed: Option<Hold> = None;
    let minus_inf = Value::Float(f64::NEG_INFINITY);
    for (window, threshold, reserved, forecast) in [
        (FIVE_HOUR, &settings.pause_at_percent, reserved_five, five),
        (
            WEEKLY,
            &settings.weekly_pause_at_percent,
            reserved_weekly,
            weekly,
        ),
    ] {
        let reading = get(readings, window, &Value::None)?;
        let percent = window_percent(reading, now)?;
        if matches!(percent, Value::None) {
            if let Some(notes) = &mut notes {
                notes.push(text(format!("no reading: {provider} {window}")));
            }
            continue;
        }
        if ge(&add(&add(&percent, &reserved)?, forecast)?, threshold)? {
            let reset = index(reading, "resets_at")?;
            let waitable = gt(reset, now)?;
            let resume_at = if waitable { reset } else { &Value::None };
            let suffix = if waitable {
                ""
            } else {
                " and the window has nothing left to wait for"
            };
            let reason = format!(
                "{provider} {} usage {}% + reserved {}% + forecast {}% reaches the {}% threshold{suffix}",
                label(window), fixed(&percent)?, fixed(&reserved)?, fixed(forecast)?, string(threshold)?,
            );
            let hold = Hold {
                provider: provider.to_owned(),
                window,
                percent,
                forecast: forecast.clone(),
                resume_at: resume_at.clone(),
                reason,
                waitable,
                resets_at: Value::None,
                outstanding: false,
            };
            if let Some(best) = &timed {
                let best_key = if best.waitable {
                    &best.resume_at
                } else {
                    &minus_inf
                };
                let hold_key = if waitable { reset } else { &minus_inf };
                if !gt(hold_key, best_key)? {
                    continue;
                }
            }
            timed = Some(hold);
        }
    }
    Ok(timed.map_or(Decision::Go, Decision::Hold))
}

/// Builds a reservation component from the current reading and forecast.
pub(crate) fn component(reading: &Value, amount: &Value, now: &Value) -> Result<Value> {
    let percent = window_percent(reading, now)?;
    let reset = if reading.truthy() {
        index(reading, "resets_at")?.clone()
    } else {
        Value::None
    };
    Ok(obj([
        ("amount", amount.clone()),
        ("start", percent),
        ("window_resets_at", reset),
    ]))
}
