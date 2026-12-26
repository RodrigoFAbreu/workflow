//! The operation of the usage accounts of `job`: `jobusage.call`. Its first argument names the
//! function and its second one is an object with all that the function gets.
//! `rust/parity/components/controller/adapters/job_usage_wrappers.py` is the Python side.

use std::cell::Cell;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::contract::dict;
use super::job_record::{each, raised, string, Given, Stepping};
use super::managed::outcome;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::job::{self, Accounts, EndReadings, JobError, UsageHold, UsageTicker};
use crate::runtime;
use crate::usage;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("jobusage.call", call)];

const TOKEN: &str = "0123456789abcdef";

const WINDOWS: [&str; 4] = [usage::FIVE_HOUR, usage::WEEKLY, "run_cap", "repository_cap"];

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    runtime::fix_token(TOKEN);
    let name = text(args.required(0, "name")?)?;
    let given = &Given(args.required(1, "given")?);
    let result = match name {
        "never_launched" => {
            let launched = |record: &Value| Ok(job::never_launched(record));
            Ok(each(given.items("records")?, launched, Value::Bool))
        }
        "reservation" => Ok(each(given.items("records")?, reservation, |shown| shown)),
        "hold" => Ok(hold(given)?),
        "start_block" => {
            let root = given.path("runtime_root")?;
            let tokens = given.list("tokens")?;
            let blocks: job::Result<_> = tokens
                .iter()
                .map(|token| job::usage_start_block(root, token))
                .collect();
            blocks.map(Value::List)
        }
        "end_block" => {
            let read = |path: &Value| {
                let path = match path {
                    Value::Str(path) => path.as_str(),
                    _ => "",
                };
                let ended = job::usage_end_block(given.value("block"), Path::new(path));
                Ok(Value::List(vec![ended.block, ended.first, ended.last]))
            };
            Ok(each(given.items("paths")?, read, |shown| shown))
        }
        "end_fields" => {
            let (first, last) = (given.value("first"), given.value("last"));
            Ok(job::usage_end_fields(given.value("block"), first, last))
        }
        "settle" | "dispatch" | "account" | "mark" => accounts(name, given)?,
        "tick" => tick(given)?,
        name => return Err(BadRequest(format!("no function {name}"))),
    };
    Ok(outcome(result))
}

/// The recorded length of a reservation, and the time between two renewals.
fn reservation(record: &Value) -> job::Result<Value> {
    let seconds = job::reservation_seconds(record);
    let interval = job::renewal_interval(&seconds).map_or_else(
        |error| raised(&error),
        |interval| Value::Float(interval.as_secs_f64()),
    );
    Ok(Value::List(vec![seconds, interval]))
}

fn hold(given: &Given) -> Result<Value, BadRequest> {
    let window = given.text("window")?;
    let window = WINDOWS.into_iter().find(|known| *known == window);
    let hold = usage::Hold {
        provider: given.text("provider")?.to_owned(),
        window: window.ok_or_else(|| BadRequest("no such window".to_owned()))?,
        percent: given.value("percent").clone(),
        forecast: given.value("forecast").clone(),
        resume_at: given.value("resume_at").clone(),
        reason: given.text("reason")?.to_owned(),
        waitable: given.is("waitable"),
        resets_at: given.value("resets_at").clone(),
        outstanding: given.is("outstanding"),
    };
    let hold = UsageHold::new(hold, given.list("preflight_events")?);
    let events = hold.preflight_events.into_iter().map(string).collect();
    Ok(dict(vec![
        ("provider", string(hold.provider)),
        ("window", string(hold.window)),
        ("percent", hold.percent),
        ("forecast", hold.forecast),
        ("resume_at", hold.resume_at),
        ("reason", string(hold.reason)),
        ("waitable", Value::Bool(hold.waitable)),
        ("resets_at", hold.resets_at),
        ("outstanding", Value::Bool(hold.outstanding)),
        ("preflight_events", Value::List(events)),
        ("mid_job", Value::Bool(hold.mid_job)),
    ]))
}

fn seconds(given: &Given) -> Result<f64, BadRequest> {
    match given.value("now") {
        Value::Float(now) => Ok(*now),
        _ => Err(BadRequest("now is no float".to_owned())),
    }
}

/// Every reading of the budget's time is one second after the last one.
fn accounts(name: &str, given: &Given) -> Result<job::Result<Value>, BadRequest> {
    let next = Cell::new(seconds(given)?);
    let now = || next.replace(next.get() + 1.0);
    let accounts = Accounts {
        runtime_root: given.path("runtime_root")?,
        now: &now,
        clock: &Stepping::new()?,
    };
    let quiet = given.is("quiet");
    let mut statuses = job::TERMINAL_STATUSES.to_vec();
    if given.is("completed") {
        statuses.push(job::STATUS_COMPLETED);
    }
    Ok(match name {
        "settle" => accounts.settle(quiet).map(|settled| {
            let shown = settled.into_iter().map(|item| {
                let item = [item.token.as_str(), &item.job_id, item.action];
                Value::List(item.map(string).to_vec())
            });
            Value::List(shown.collect())
        }),
        "dispatch" => accounts
            .dispatch(given.items("results")?.to_vec(), quiet)
            .map(Value::List),
        "account" => {
            let readings = EndReadings {
                end: given.value("end"),
                first: given.value("first"),
            };
            accounts.account(given.value("record").clone(), readings, &statuses)
        }
        _ => {
            let (id, token) = (given.value("job_id"), given.value("token"));
            let (action, entry) = (given.text("action")?, given.field("entry"));
            accounts
                .mark_done(id, token, action, entry, &statuses)
                .map(|written| written.unwrap_or(Value::None))
        }
    })
}

/// Lets a ticker run for some renewals and stops it. The number of the renewals is left to chance, so
/// the log of the events goes, and each different line of it is shown once.
fn tick(given: &Given) -> Result<job::Result<Value>, BadRequest> {
    let (root, at) = (given.path("runtime_root")?, seconds(given)?);
    let readings = Arc::new(AtomicU32::new(0));
    let counted = Arc::clone(&readings);
    let now = move || {
        // The name of a temporary file is fixed for one thread, and this runs in the ticker's.
        runtime::fix_token(TOKEN);
        counted.fetch_add(1, Ordering::SeqCst);
        at
    };
    let ticker = match UsageTicker::new(root, given.value("token"), given.value("seconds"), now) {
        Ok(ticker) => ticker,
        Err(error) => return Ok(Err(error)),
    };
    if let Err(error) = ticker.start() {
        return Ok(Err(error));
    }
    let count = || readings.load(Ordering::SeqCst);
    let end = Instant::now() + Duration::from_secs(20);
    while count() < 6 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(ticker);
    let stopped_at = count();
    std::thread::sleep(Duration::from_millis(30));
    let log = root.join(usage::EVENTS_FILE);
    let lines = fs::read_to_string(&log).unwrap_or_default();
    let _ = fs::remove_file(&log);
    let mut seen = HashSet::new();
    let lines = lines.lines().filter(|line| seen.insert(*line)).map(string);
    Ok(Ok::<_, JobError>(dict(vec![
        ("renewed", Value::Bool(stopped_at >= 6)),
        ("stopped", Value::Bool(stopped_at == count())),
        ("events", Value::List(lines.collect())),
    ])))
}
