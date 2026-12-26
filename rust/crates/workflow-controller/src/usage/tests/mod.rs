mod admission;
mod completion;
mod readers;
mod records;
mod replay;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use super::*;
use crate::{runtime::Raised, value};

const NOW: i64 = 1_790_000_000;
const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;
const FIVE_RESET: i64 = NOW + 3 * HOUR;
const WEEK_RESET: i64 = NOW + 3 * DAY;
const NEXT_FIVE: i64 = FIVE_RESET + 5 * HOUR;
const NEXT_WEEK: i64 = WEEK_RESET + 7 * DAY;

struct Root(PathBuf);

impl Root {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("wc-usage-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn record(&self) -> Value {
        load_record(self.path()).unwrap()
    }

    fn seed(&self, five: i64, weekly: i64) {
        record_reading(
            self.path(),
            &end_at(five, weekly, NOW, FIVE_RESET, WEEK_RESET),
        )
        .unwrap();
    }

    fn admit(&self, now: i64, limits: &Limits) -> Admission {
        self.admit_as(now, limits, &text("/repo"), &text("run-1"), &[])
    }

    fn admit_as(
        &self,
        now: i64,
        limits: &Limits,
        repository: &Value,
        run_id: &Value,
        readings: &[Value],
    ) -> Admission {
        admit(
            self.path(),
            AdmissionRequest {
                provider: match &limits.provider {
                    Value::Str(provider) => provider,
                    other => panic!("expected provider, got {other:?}"),
                },
                role: &text("implement"),
                model: &text("opus"),
                repository,
                run_id,
                limits,
                now: &n(now),
                readings,
                reserve: true,
            },
        )
        .unwrap()
    }

    fn token(&self) -> String {
        self.admit(NOW, &Limits::default()).token.unwrap()
    }

    fn complete(
        &self,
        token: &str,
        now: i64,
        end: &Value,
        block: &Value,
        start: &Value,
    ) -> CompleteResult {
        complete(
            self.path(),
            token,
            Completion {
                end_readings: end,
                outcome: OUTCOME_OK,
                now: &n(now),
                usage_block: block,
                stream_start: start,
            },
        )
        .unwrap()
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn n(value: i64) -> Value {
    Value::int(value)
}

fn json(input: &str) -> Value {
    value::loads(input).unwrap()
}

fn at<'a>(value: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(value, |node, key| {
        node.get(key)
            .unwrap_or_else(|| panic!("missing {path:?} in {value:?}"))
    })
}

fn edit(value: &mut Value, path: &[&str], replacement: Option<Value>) {
    let (key, parents) = path.split_last().unwrap();
    let mut node = value;
    for name in parents {
        let Value::Dict(items) = node else {
            panic!("expected object at {name}");
        };
        node = &mut items.iter_mut().find(|(key, _)| key == name).unwrap().1;
    }
    let Value::Dict(items) = node else {
        panic!("expected object parent for {key}");
    };
    match replacement {
        Some(replacement) => set(items, key, replacement),
        None => items.retain(|(name, _)| name != key),
    }
}

fn reading_for(provider: &str, window: &str, percent: f64, reset: i64, observed: i64) -> Value {
    make_reading(
        &text(provider),
        &text(window),
        &Value::Float(percent),
        &n(reset),
        &n(observed),
        &text("test"),
    )
    .unwrap()
}

fn reading(window: &str, percent: f64, reset: i64, observed: i64) -> Value {
    reading_for(PROVIDER_CLAUDE, window, percent, reset, observed)
}

fn end_at(five: i64, weekly: i64, now: i64, reset: i64, week_reset: i64) -> [Value; 2] {
    [
        reading(FIVE_HOUR, five as f64, reset, now),
        reading(WEEKLY, weekly as f64, week_reset, now),
    ]
}

fn end(five: i64, weekly: i64, now: i64) -> Value {
    Value::List(end_at(five, weekly, now, FIVE_RESET, WEEK_RESET).into())
}

fn run_charge(record: &Value) -> Value {
    run_spent(record, PROVIDER_CLAUDE, &text("run-1")).unwrap()
}

fn repo_charge(record: &Value, now: i64) -> Value {
    repository_spent(record, PROVIDER_CLAUDE, &text("/repo"), &n(now)).unwrap()
}

fn current_forecast(record: &Value, limits: &Limits) -> [Value; 2] {
    forecast(
        record,
        PROVIDER_CLAUDE,
        &text("implement"),
        &text("opus"),
        limits,
    )
    .unwrap()
}

fn list(value: &Value) -> &[Value] {
    let Value::List(items) = value else {
        panic!("expected list, got {value:?}");
    };
    items
}

fn assert_refusal<T>(result: std::result::Result<T, Raised>) {
    match result {
        Err(error) => assert_eq!(error.class_name(), "UsageRecordError"),
        _ => panic!("expected UsageRecordError"),
    }
}
