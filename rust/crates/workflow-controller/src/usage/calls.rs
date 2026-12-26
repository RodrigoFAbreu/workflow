//! Changes to the shared usage record.

use std::{cmp::Ordering, path::Path};

use workflow_core::entropy;
use workflow_core::pyfmt::os::oserror;

use super::{readings::compare, *};
use crate::{
    pynum::Num,
    runtime::{self, Raised},
};

type CallResult<T> = std::result::Result<T, Raised>;
type WindowReadings = Vec<(Value, Value)>;

fn section_mut<'a>(record: &'a mut Value, name: &str) -> &'a mut Pairs {
    let Value::Dict(sections) = record else {
        unreachable!("record was validated");
    };
    let Some((_, Value::Dict(items))) = sections.iter_mut().find(|(key, _)| key == name) else {
        unreachable!("record section was validated");
    };
    items
}

fn section<'a>(record: &'a Value, name: &str) -> &'a Pairs {
    let Some(Value::Dict(items)) = record.get(name) else {
        unreachable!("record section was validated");
    };
    items
}

fn pop(items: &mut Pairs, key: &str) -> Option<Value> {
    let position = items.iter().position(|(name, _)| name == key)?;
    Some(items.remove(position).1)
}

fn reservation_section(record: &Value, token: &str) -> &'static str {
    if field(record, "reservations")
        .get(token)
        .is_some_and(Value::truthy)
    {
        "reservations"
    } else {
        "lapsed"
    }
}

fn save_and_emit(
    root: &Path,
    record: &Value,
    events: &[Event],
    now: &Value,
    notify: &dyn Fn(&Value),
) -> CallResult<()> {
    save(root, record)?;
    emit(root, events, now, notify)?;
    Ok(())
}

fn arithmetic(a: &Value, b: &Value, op: &str) -> Result<Value> {
    let Some((left, right)) = Num::from_value(a).zip(Num::from_value(b)) else {
        return Err(type_error(format!(
            "unsupported operand type(s) for {op}: '{}' and '{}'",
            a.type_name(),
            b.type_name()
        )));
    };
    Ok(if op == "+" {
        left.add(&right)?.into()
    } else if matches!((&left, &right), (Num::Int(_), Num::Int(_))) {
        left.add(&right.mul(&Num::from(-1))?)?.into()
    } else {
        Value::Float(left.to_f64()? - right.to_f64()?)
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

fn max(first: &Value, second: &Value) -> Result<Value> {
    Ok(if gt(second, first)? { second } else { first }.clone())
}

fn token_hex() -> Result<String> {
    let mut raw = [0u8; 16];
    entropy::random_bytes(&mut raw).map_err(|error| oserror(&error, None, None))?;
    Ok(raw.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The decision and forecast for one admission request.
pub(crate) struct Admission {
    pub(crate) token: Option<String>,
    pub(crate) hold: Option<Hold>,
    pub(crate) forecast: [Value; 2],
    pub(crate) notes: Vec<Value>,
}

pub(crate) struct AdmissionRequest<'a> {
    pub(crate) provider: &'a str,
    pub(crate) role: &'a Value,
    pub(crate) model: &'a Value,
    pub(crate) repository: &'a Value,
    pub(crate) run_id: &'a Value,
    pub(crate) limits: &'a Limits,
    pub(crate) now: &'a Value,
    pub(crate) readings: &'a [Value],
    pub(crate) reserve: bool,
}

/// Checks usage and optionally reserves the forecast under the record lock.
pub(crate) fn admit(root: &Path, request: AdmissionRequest<'_>) -> CallResult<Admission> {
    admit_with_notify(root, request, &super::notify)
}

/// Checks usage with an injected event callback.
pub(crate) fn admit_with_notify(
    root: &Path,
    request: AdmissionRequest<'_>,
    notify: &dyn Fn(&Value),
) -> CallResult<Admission> {
    admit_with_token(root, request, &token_hex, notify)
}

pub(crate) fn admit_with_token(
    root: &Path,
    request: AdmissionRequest<'_>,
    next_token: &dyn Fn() -> Result<String>,
    notify: &dyn Fn(&Value),
) -> CallResult<Admission> {
    let AdmissionRequest {
        provider,
        role,
        model,
        repository,
        run_id,
        limits,
        now,
        readings,
        reserve,
    } = request;
    let _lock = runtime::usage_lock(root)?;
    let mut record = load_record(root)?;
    merge_into(&mut record, readings)?;
    let events = maintain(&mut record, now)?;
    let forecast = forecast(&record, provider, role, model, limits)?;
    let stored = current_readings(&record, provider)?;
    let mut notes = Vec::new();
    let mut reservations = Vec::new();
    for (_, reservation) in section(&record, "reservations") {
        if index(reservation, "provider")? == &text(provider) {
            reservations.push(reservation.clone());
        }
    }
    let decision = evaluate(Evaluation {
        provider,
        readings: &stored,
        reservations: &reservations,
        settings: limits,
        forecast: [&forecast[0], &forecast[1]],
        run_spent: &run_spent(&record, provider, run_id)?,
        run_outstanding: &run_outstanding(&record, provider, run_id)?,
        repository_spent: &repository_spent(&record, provider, repository, now)?,
        repository_outstanding: &repository_outstanding(&record, provider, repository, now)?,
        now,
        notes: Some(&mut notes),
        run_named: !matches!(run_id, Value::None),
        repository_named: !matches!(repository, Value::None),
        repository_window_resets_at: &repository_window_resets_at(
            &record, provider, repository, now,
        )?,
    })?;
    let (token, hold) = match decision {
        Decision::Go if reserve => {
            let token = next_token()?;
            let five = component(field(&stored, FIVE_HOUR), &forecast[0], now)?;
            let weekly = component(field(&stored, WEEKLY), &forecast[1], now)?;
            let baseline = |component: &Value| {
                obj([
                    ("start", field(component, "start").clone()),
                    (
                        "window_resets_at",
                        field(component, "window_resets_at").clone(),
                    ),
                ])
            };
            let baseline = obj([(FIVE_HOUR, baseline(&five)), (WEEKLY, baseline(&weekly))]);
            let reservation = obj([
                ("provider", text(provider)),
                ("role", role.clone()),
                ("model", model.clone()),
                ("repository", repository.clone()),
                ("run_id", run_id.clone()),
                ("job_id", Value::None),
                ("created_at", now.clone()),
                ("renewed_at", now.clone()),
                (
                    "expires_at",
                    arithmetic(now, &limits.reservation_seconds, "+")?,
                ),
                ("rolled_over", Value::int(0)),
                (FIVE_HOUR, five),
                (WEEKLY, weekly),
                ("baseline", baseline),
            ]);
            set(
                section_mut(&mut record, "reservations"),
                &token,
                reservation,
            );
            touch_run(&mut record, provider, run_id, now)?;
            (Some(token), None)
        }
        Decision::Go => (None, None),
        Decision::Hold(hold) => (None, Some(hold)),
    };
    save_and_emit(root, &record, &events, now, notify)?;
    Ok(Admission {
        token,
        hold,
        forecast,
        notes,
    })
}

/// Records a job identifier on a live or lapsed reservation.
pub(crate) fn bind_job(root: &Path, token: &str, job_id: &str, now: &Value) -> CallResult<bool> {
    bind_job_with_notify(root, token, job_id, now, &super::notify)
}

pub(crate) fn bind_job_with_notify(
    root: &Path,
    token: &str,
    job_id: &str,
    now: &Value,
    notify: &dyn Fn(&Value),
) -> CallResult<bool> {
    let _lock = runtime::usage_lock(root)?;
    let mut record = load_record(root)?;
    let events = maintain(&mut record, now)?;
    let name = reservation_section(&record, token);
    let mut found = false;
    if let Some((_, Value::Dict(reservation))) = section_mut(&mut record, name)
        .iter_mut()
        .find(|(key, _)| key == token)
    {
        set(reservation, "job_id", text(job_id));
        found = true;
    }
    save_and_emit(root, &record, &events, now, notify)?;
    Ok(found)
}

/// Extends a live lease or returns a lapsed reservation to the live section.
pub(crate) fn renew(
    root: &Path,
    token: &str,
    reservation_seconds: &Value,
    now: &Value,
) -> CallResult<&'static str> {
    renew_with_notify(root, token, reservation_seconds, now, &super::notify)
}

pub(crate) fn renew_with_notify(
    root: &Path,
    token: &str,
    reservation_seconds: &Value,
    now: &Value,
    notify: &dyn Fn(&Value),
) -> CallResult<&'static str> {
    let _lock = runtime::usage_lock(root)?;
    let mut record = load_record(root)?;
    let events = maintain(&mut record, now)?;
    let live = field(&record, "reservations").get(token);
    let (result, reservation) = if let Some(live) = live {
        (RENEWED, Some(live.clone()))
    } else if field(&record, "settled").get(token).is_none() {
        let reservation = pop(section_mut(&mut record, "lapsed"), token);
        (
            if reservation.is_some() {
                REVIVED
            } else {
                UNKNOWN
            },
            reservation,
        )
    } else {
        (UNKNOWN, None)
    };
    if let Some(Value::Dict(mut items)) = reservation {
        if result == REVIVED {
            pop(&mut items, "reason");
            pop(&mut items, "lapsed_at");
        }
        set(&mut items, "renewed_at", now.clone());
        set(
            &mut items,
            "expires_at",
            arithmetic(now, reservation_seconds, "+")?,
        );
        let mut reservation = Value::Dict(items);
        roll_over(&record, &mut reservation, now)?;
        touch_run(
            &mut record,
            provider_of(&reservation),
            field(&reservation, "run_id"),
            now,
        )?;
        set(section_mut(&mut record, "reservations"), token, reservation);
    }
    save_and_emit(root, &record, &events, now, notify)?;
    Ok(result)
}

fn provider_of(reservation: &Value) -> &str {
    let Some(Value::Str(provider)) = reservation.get("provider") else {
        unreachable!("reservation provider was validated");
    };
    provider
}

/// Caps the renewal cadence at one minute.
pub(crate) fn renewal_interval(reservation_seconds: f64) -> f64 {
    let quarter = reservation_seconds / 4.0;
    if quarter < 60.0 {
        quarter
    } else {
        60.0
    }
}

/// The outcome of releasing a reservation.
pub(crate) struct CompleteResult {
    pub(crate) status: &'static str,
    pub(crate) entry: Option<Value>,
    pub(crate) reason: Option<&'static str>,
}

fn block_reading(
    window: &str,
    percent: &Value,
    resets: &Value,
    observed: &Value,
) -> Result<(Value, Value)> {
    let percent = Num::from_value(percent).ok_or_else(|| type_error("expected a percentage"))?;
    Ok((
        text(window),
        obj([
            ("provider", Value::None),
            ("window", text(window)),
            ("percent", Value::Float(percent.to_f64()?)),
            ("resets_at", resets.clone()),
            ("observed_at", observed.clone()),
            ("source", text("job-record")),
        ]),
    ))
}

fn end_readings_from_block(block: &Value) -> Result<WindowReadings> {
    let mut readings = Vec::new();
    if !block.truthy() {
        return Ok(readings);
    }
    require_get(block)?;
    let observed = field(block, "end_observed_at");
    for (window, figure, reset_key) in [
        (FIVE_HOUR, "five_hour_end", "end_window_resets_at"),
        (WEEKLY, "weekly_end", "weekly_end_resets_at"),
    ] {
        let value = field(block, figure);
        if !is_percent(value) || (window == WEEKLY && block.get(reset_key).is_none()) {
            continue;
        }
        let reset = field(block, reset_key);
        let reset = if is_number(reset) {
            reset
        } else {
            &Value::None
        };
        readings.push(block_reading(window, value, reset, observed)?);
    }
    Ok(readings)
}

fn first_readings_from_block(block: &Value) -> Result<WindowReadings> {
    let mut readings = Vec::new();
    if !block.truthy() {
        return Ok(readings);
    }
    require_get(block)?;
    for (window, figure, reset_key) in [
        (FIVE_HOUR, "five_hour_first", "five_hour_first_resets_at"),
        (WEEKLY, "weekly_first", "weekly_first_resets_at"),
    ] {
        let value = field(block, figure);
        let reset = field(block, reset_key);
        if is_percent(value) && is_number(reset) {
            readings.push(block_reading(window, value, reset, &Value::None)?);
        }
    }
    Ok(readings)
}

enum Delta {
    Unknown,
    Measured(Value),
    AfterReset(Value),
}

impl Delta {
    fn kind(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Measured(_) => "measured",
            Self::AfterReset(_) => "after_reset",
        }
    }

    fn measured(&self) -> &Value {
        match self {
            Self::Measured(value) => value,
            _ => &Value::None,
        }
    }

    fn after_reset(&self) -> &Value {
        match self {
            Self::AfterReset(value) => value,
            _ => &Value::None,
        }
    }
}

fn window_delta(
    start: &Value,
    start_resets: &Value,
    end: Option<&Value>,
    created_at: &Value,
    lower_start: &Value,
) -> Result<Delta> {
    let Some(end) = end.filter(|_| !matches!(start, Value::None)) else {
        return Ok(Delta::Unknown);
    };
    let start = if !matches!(lower_start, Value::None)
        && compare(lower_start, start, "<")? == Some(Ordering::Less)
    {
        lower_start
    } else {
        start
    };
    require_get(end)?;
    let end_resets = field(end, "resets_at");
    let (same, later) = if matches!(end_resets, Value::None) {
        let same = matches!(
            compare(index(end, "percent")?, start, ">=")?,
            Some(Ordering::Equal | Ordering::Greater)
        );
        (same, !same)
    } else {
        if matches!(start_resets, Value::None) {
            return Ok(Delta::Unknown);
        }
        let same = same_window(start_resets, end_resets)?;
        (same, gt(end_resets, start_resets)? && !same)
    };
    if same {
        let observed = field(end, "observed_at");
        if (matches!(observed, Value::None) && field(end, "source") == &text("job-record"))
            || (!matches!(observed, Value::None) && gt(observed, created_at)?)
        {
            let difference = arithmetic(index(end, "percent")?, start, "-")?;
            return Ok(Delta::Measured(max(&Value::Float(0.0), &difference)?));
        }
    } else if later {
        return Ok(Delta::AfterReset(max(
            &Value::Float(0.0),
            index(end, "percent")?,
        )?));
    }
    Ok(Delta::Unknown)
}

fn reading_for<'a>(readings: &'a WindowReadings, window: &str) -> Option<&'a Value> {
    readings
        .iter()
        .find(|(key, _)| matches!(key, Value::Str(name) if name == window))
        .map(|(_, reading)| reading)
}

fn completion_delta(
    window: &str,
    baseline: &Value,
    end: &WindowReadings,
    first: &WindowReadings,
    created: &Value,
) -> Result<Delta> {
    let component = index(baseline, window)?;
    let mut start = index(component, "start")?;
    let mut start_resets = index(component, "window_resets_at")?;
    let mut lower_percent = &Value::None;
    if let Some(lower) = reading_for(first, window).filter(|_| !matches!(start_resets, Value::None))
    {
        let lower_reset = index(lower, "resets_at")?;
        if same_window(lower_reset, start_resets)? {
            lower_percent = index(lower, "percent")?;
        } else if gt(lower_reset, start_resets)? && le(start_resets, created)? {
            // A baseline already expired at admission can move to the stream's window.
            start = index(lower, "percent")?;
            start_resets = lower_reset;
        }
    }
    window_delta(
        start,
        start_resets,
        reading_for(end, window),
        created,
        lower_percent,
    )
}

pub(crate) struct Completion<'a> {
    pub(crate) end_readings: &'a Value,
    pub(crate) outcome: &'a str,
    pub(crate) now: &'a Value,
    pub(crate) usage_block: &'a Value,
    pub(crate) stream_start: &'a Value,
}

/// Releases a reservation and records any charge in the same write.
pub(crate) fn complete(
    root: &Path,
    token: &str,
    completion: Completion<'_>,
) -> CallResult<CompleteResult> {
    complete_with_notify(root, token, completion, &super::notify)
}

pub(crate) fn complete_with_notify(
    root: &Path,
    token: &str,
    completion: Completion<'_>,
    notify: &dyn Fn(&Value),
) -> CallResult<CompleteResult> {
    let Completion {
        end_readings,
        outcome,
        now,
        usage_block,
        stream_start,
    } = completion;
    let _lock = runtime::usage_lock(root)?;
    let mut record = load_record(root)?;
    let events = maintain(&mut record, now)?;
    let name = reservation_section(&record, token);
    let Some(reservation) = pop(section_mut(&mut record, name), token) else {
        let (reason, event) = if field(&record, "settled").get(token).is_some() {
            ("already_settled", "usage_complete_already_settled")
        } else {
            ("unknown_token", "usage_complete_unknown_token")
        };
        save_and_emit(root, &record, &events, now, notify)?;
        append_event(
            root,
            event,
            now,
            &vec![("token".into(), text(token))],
            notify,
        )?;
        return Ok(CompleteResult {
            status: COMPLETE_NOOP,
            entry: None,
            reason: Some(reason),
        });
    };
    let other = if name == "reservations" {
        "lapsed"
    } else {
        "reservations"
    };
    pop(section_mut(&mut record, other), token);
    if outcome == OUTCOME_NOT_STARTED {
        save_and_emit(root, &record, &events, now, notify)?;
        return Ok(CompleteResult {
            status: COMPLETE_NOT_STARTED,
            entry: None,
            reason: None,
        });
    }
    let baseline = index(&reservation, "baseline")?;
    let end = if matches!(end_readings, Value::None) {
        end_readings_from_block(usage_block)?
    } else {
        by_window(end_readings)?
    };
    let first = if matches!(stream_start, Value::None) {
        first_readings_from_block(usage_block)?
    } else {
        by_window(stream_start)?
    };
    let provider = provider_of(&reservation);
    let created = index(&reservation, "created_at")?;
    let five = completion_delta(FIVE_HOUR, baseline, &end, &first, created)?;
    let weekly = completion_delta(WEEKLY, baseline, &end, &first, created)?;
    let reserved_five = index(index(&reservation, FIVE_HOUR)?, "amount")?;
    let charged = match &five {
        Delta::Measured(measured) => measured.clone(),
        Delta::AfterReset(after) => max(after, reserved_five)?,
        Delta::Unknown => reserved_five.clone(),
    };
    let end_five = reading_for(&end, FIVE_HOUR).filter(|reading| reading.truthy());
    let end_resets = match end_five {
        Some(reading) => {
            require_get(reading)?;
            field(reading, "resets_at")
        }
        None => &Value::None,
    };
    let entry = ledger_entry(
        &text(token),
        &reservation,
        now,
        LedgerDelta {
            end_resets,
            five_hour: five.measured(),
            weekly: weekly.measured(),
            after_five: five.after_reset(),
            after_weekly: weekly.after_reset(),
            charged: &charged,
            delta: &text(five.kind()),
        },
    )?;
    append_ledger(&mut record, entry.clone())?;
    charge_run(
        &mut record,
        provider,
        field(&reservation, "run_id"),
        &charged,
        now,
    )?;

    let stored = field(field(field(&record, "readings"), provider), FIVE_HOUR);
    let mut current_resets = Value::None;
    if stored.truthy() {
        let resets = index(stored, "resets_at")?;
        if gt(resets, now)? {
            current_resets = resets.clone();
        }
    }
    if matches!(current_resets, Value::None) {
        let known = index(index(&reservation, FIVE_HOUR)?, "window_resets_at")?;
        let known = if matches!(known, Value::None) {
            index(index(baseline, FIVE_HOUR)?, "window_resets_at")?
        } else {
            known
        };
        current_resets = new_window(&record, provider, FIVE_HOUR, known, now)?.1;
    }
    let mut ended = end_resets;
    if matches!(ended, Value::None) {
        ended = if matches!(current_resets, Value::None) {
            index(index(baseline, FIVE_HOUR)?, "window_resets_at")?
        } else {
            &current_resets
        };
    }
    if !matches!(five, Delta::Measured(_)) && !matches!(ended, Value::None) && le(ended, now)? {
        ended = &current_resets;
    }
    let start_window = index(index(baseline, FIVE_HOUR)?, "window_resets_at")?;
    let repo_amount = if !matches!(start_window, Value::None)
        && !matches!(ended, Value::None)
        && same_window(start_window, ended)?
    {
        &charged
    } else if let Delta::AfterReset(after) = &five {
        after
    } else {
        reserved_five
    };
    charge_repository(
        &mut record,
        provider,
        field(&reservation, "repository"),
        ended,
        repo_amount,
        now,
    )?;
    set(section_mut(&mut record, "settled"), token, now.clone());

    let mut incoming = Vec::new();
    for (_, reading) in end {
        require_get(&reading)?;
        if field(&reading, "provider").truthy()
            && !matches!(field(&reading, "resets_at"), Value::None)
        {
            incoming.push(reading);
        }
    }
    merge_into(&mut record, &incoming)?;
    save_and_emit(root, &record, &events, now, notify)?;
    Ok(CompleteResult {
        status: COMPLETE_CHARGED,
        entry: Some(entry),
        reason: None,
    })
}

/// A sweep action for a job bound to a reservation.
pub(crate) struct Settled {
    pub(crate) token: String,
    pub(crate) job_id: String,
    pub(crate) action: &'static str,
}

/// Reads whether a token is outstanding, settled or absent.
pub(crate) fn token_state(root: &Path, token: &str, _now: &Value) -> CallResult<&'static str> {
    let record = {
        let _lock = runtime::usage_lock(root)?;
        load_record(root)?
    };
    if field(&record, "reservations").get(token).is_some()
        || field(&record, "lapsed").get(token).is_some()
    {
        Ok("present")
    } else if field(&record, "settled").get(token).is_some() {
        Ok("settled")
    } else {
        Ok("orphan")
    }
}

/// Revisits bound jobs and completes those that are ready to settle.
pub(crate) fn settle_pending(
    root: &Path,
    load_job: &dyn Fn(&str) -> CallResult<Option<Value>>,
    never_launched: &dyn Fn(&Value) -> CallResult<bool>,
    is_terminal: &dyn Fn(&Value) -> CallResult<bool>,
    now: &Value,
) -> CallResult<Vec<Settled>> {
    settle_pending_with_notify(
        root,
        load_job,
        never_launched,
        is_terminal,
        now,
        &super::notify,
    )
}

pub(crate) fn settle_pending_with_notify(
    root: &Path,
    load_job: &dyn Fn(&str) -> CallResult<Option<Value>>,
    never_launched: &dyn Fn(&Value) -> CallResult<bool>,
    is_terminal: &dyn Fn(&Value) -> CallResult<bool>,
    now: &Value,
    notify: &dyn Fn(&Value),
) -> CallResult<Vec<Settled>> {
    let mut record = {
        let _lock = runtime::usage_lock(root)?;
        load_record(root)?
    };
    maintain(&mut record, now)?;
    let live = section(&record, "reservations");
    let lapsed = section(&record, "lapsed");
    let mut settled = Vec::new();
    for (token, reservation) in live.iter().chain(lapsed) {
        let Some(Value::Str(job_id)) = reservation.get("job_id").filter(|value| value.truthy())
        else {
            continue;
        };
        let empty = Value::Dict(Vec::new());
        let job = load_job(job_id)?;
        let (action, outcome, end_readings, usage_block) = if let Some(job) = &job {
            if !is_terminal(job)? {
                continue;
            }
            require_get(job)?;
            let block = job
                .get("usage")
                .filter(|value| value.truthy())
                .unwrap_or(&empty);
            require_get(block)?;
            match field(block, "accounting") {
                Value::Str(state) if state == "done" => continue,
                Value::Str(state) if state == "pending" => {
                    ("charged", OUTCOME_OK, &Value::None, block)
                }
                _ if never_launched(job)? => (
                    "not_started",
                    OUTCOME_NOT_STARTED,
                    &Value::None,
                    &Value::None,
                ),
                _ => ("unknown", OUTCOME_OK, &empty, &Value::None),
            }
        } else if field(&record, "lapsed").get(token).is_some() {
            (
                "not_started",
                OUTCOME_NOT_STARTED,
                &Value::None,
                &Value::None,
            )
        } else {
            continue;
        };
        complete_with_notify(
            root,
            token,
            Completion {
                end_readings,
                outcome,
                now,
                usage_block,
                stream_start: &Value::None,
            },
            notify,
        )?;
        settled.push(Settled {
            token: token.clone(),
            job_id: job_id.clone(),
            action,
        });
    }
    Ok(settled)
}

/// Maintains a snapshot in memory without taking the usage lock.
pub(crate) fn snapshot(root: &Path, now: &Value) -> CallResult<Value> {
    let mut record = load_record(root)?;
    maintain(&mut record, now)?;
    Ok(record)
}
