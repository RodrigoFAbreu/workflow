//! The bounded, asynchronous sender: a queue of 256 events, one thread, a few retries, a circuit
//! breaker and one outcome line for each event.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use workflow_core::clock::{Clock, SystemClock};
use workflow_core::errors::WorkflowError;
use workflow_platform::process::Interrupts;

use super::transport::{https_transport, Attempt, Outgoing, Transport};
use super::{
    redact_url, resolve, Credentials, Event, CONFLICT, DISABLED, DROPPED, DUPLICATE, FAILED,
    NOT_CONFIGURED, REJECTED, SENT, SKIPPED,
};
use crate::runtime::{append_jsonl_best_effort, plain_name};
use crate::value::{dumps, Value};

/// How many events may wait; the one that is being sent is not among them.
pub const QUEUE_LIMIT: usize = 256;
/// After so many failed events in a row the sender skips every event for [`BREAKER_SECONDS`].
pub const BREAKER_FAILURES: u32 = 3;
pub const BREAKER_SECONDS: f64 = 300.0;
/// The flushes of a process wait `timeout_seconds` plus this, all together.
pub const FLUSH_MARGIN_SECONDS: f64 = 5.0;
/// The longest wait of a flush after an interrupt.
pub const INTERRUPTED_FLUSH_SECONDS: f64 = 2.0;
/// The longest single wait of a flush, between two looks at the clock and the interrupt.
const FLUSH_STEP: Duration = Duration::from_millis(50);

/// The name of the outcome log, in the runtime root or in the directory of a run.
pub const NOTIFICATIONS_LOG: &str = "notifications.jsonl";

/// The `notifications.*` settings.
#[derive(Clone, Debug)]
pub struct NotifierConfig {
    pub enabled: bool,
    pub url: Option<String>,
    pub api_key_file: Option<String>,
    pub timeout_seconds: u64,
    pub attempts: u64,
    pub retry_seconds: u64,
    /// `notifications.events`, through [`super::validate_events_mapping`].
    pub events: Option<Value>,
}

impl Default for NotifierConfig {
    fn default() -> Self {
        NotifierConfig {
            enabled: true,
            url: None,
            api_key_file: None,
            timeout_seconds: 5,
            attempts: 3,
            retry_seconds: 2,
            events: None,
        }
    }
}

/// What a [`Notifier`] takes from the world. A test replaces any of it.
pub struct Seams {
    pub transport: Box<Transport>,
    /// Waits for this many seconds between two attempts.
    pub sleep: Box<dyn Fn(u64) + Send + Sync>,
    /// Seconds from any fixed point, never going back.
    pub monotonic: Box<dyn Fn() -> f64 + Send + Sync>,
    /// The time that the outcome lines show.
    pub clock: Box<dyn Fn() -> String + Send + Sync>,
}

impl Default for Seams {
    fn default() -> Self {
        let start = Instant::now();
        Seams {
            transport: https_transport(),
            sleep: Box::new(|seconds| thread::sleep(Duration::from_secs(seconds))),
            monotonic: Box::new(move || start.elapsed().as_secs_f64()),
            clock: Box::new(|| SystemClock.utc_now_stamp()),
        }
    }
}

struct Job {
    event: Event,
    run_id: Option<String>,
    recovered: bool,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Job>,
    /// The queued events and the one that is being sent.
    unfinished: usize,
    started: bool,
    /// The keys of every event that was accepted or dropped.
    seen: HashSet<String>,
    /// In the order of first use.
    counts: Vec<(&'static str, usize)>,
    inert_logged: bool,
    flush_deadline: Option<f64>,
    interrupted: bool,
}

impl State {
    fn count(&mut self, status: &'static str) {
        match self.counts.iter_mut().find(|(name, _)| *name == status) {
            Some((_, n)) => *n += 1,
            None => self.counts.push((status, 1)),
        }
    }
}

struct Shared {
    config: NotifierConfig,
    runtime_root: PathBuf,
    credentials: Credentials,
    seams: Seams,
    state: Mutex<State>,
    queued: Condvar,
    done: Condvar,
}

/// The sender. Its thread starts with the first event and is never waited for: when `main` ends,
/// what was not sent is lost.
pub struct Notifier {
    shared: Arc<Shared>,
    pub(super) warned: AtomicBool,
}

type Fields = Vec<(&'static str, Value)>;

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<&String>) -> Value {
    value.map_or(Value::None, text)
}

fn number(n: u64) -> Value {
    Value::Int(n.to_string())
}

impl Notifier {
    pub fn new(
        config: NotifierConfig,
        runtime_root: &Path,
        credentials: Credentials,
        seams: Seams,
    ) -> Notifier {
        Notifier {
            shared: Arc::new(Shared {
                config,
                runtime_root: runtime_root.to_owned(),
                credentials,
                seams,
                state: Mutex::default(),
                queued: Condvar::new(),
                done: Condvar::new(),
            }),
            warned: AtomicBool::new(false),
        }
    }

    pub fn config(&self) -> &NotifierConfig {
        &self.shared.config
    }

    /// Where the outcome logs are.
    pub fn runtime_root(&self) -> &Path {
        &self.shared.runtime_root
    }

    pub fn credentials(&self) -> &Credentials {
        &self.shared.credentials
    }

    /// `disabled` (the master switch or the kill switch), `not_configured` (no URL or no key), or
    /// `None` when events are sent.
    pub fn inert_reason(&self) -> Option<&'static str> {
        self.shared.inert_reason()
    }

    pub fn active(&self) -> bool {
        self.inert_reason().is_none()
    }

    /// How many events had each outcome, and as `pending` how many have none yet.
    pub fn counts(&self) -> Vec<(&'static str, usize)> {
        let state = self.shared.lock();
        let mut out = state.counts.clone();
        if state.unfinished > 0 {
            out.push(("pending", state.unfinished));
        }
        out
    }

    /// Write the line `notifier_active` into the log of a run, unless the notifier is inert.
    /// Returns whether it was written.
    pub fn note_run_opened(&self, run_id: &str) -> bool {
        let credentials = self.credentials();
        let url = credentials.url.as_deref().map(redact_url);
        self.active()
            && self.shared.append(
                Some(run_id),
                vec![
                    ("status", text("notifier_active")),
                    ("url", optional(url.as_ref())),
                    ("url_source", optional(credentials.url_source.as_ref())),
                    ("key_source", optional(credentials.key_source.as_ref())),
                ],
            )
    }

    /// Queue an event and return. It never waits for the sender, fails or panics. An inert notifier
    /// writes one line and drops everything; a key that this process queued before, or dropped
    /// because the queue was full, is a `duplicate`. `recovered` marks an event of an earlier run
    /// that is sent again: a 422 then means that the server has it.
    pub fn emit(&self, event: Event, run_id: Option<&str>, recovered: bool) {
        let job = Job {
            event,
            run_id: run_id.map(ToOwned::to_owned),
            recovered,
        };
        let _ = catch_unwind(AssertUnwindSafe(|| self.enqueue(job)));
    }

    fn enqueue(&self, job: Job) -> Result<(), WorkflowError> {
        let shared = &self.shared;
        if let Some(reason) = shared.inert_reason() {
            shared.log_inert(reason, job.run_id.as_deref());
            return Ok(());
        }
        if !resolve(&job.event.event_type, shared.config.events.as_ref())?.enabled {
            shared.record(
                &job,
                DISABLED,
                vec![("detail", text("the event type is disabled"))],
            );
            return Ok(());
        }
        let mut state = shared.lock();
        if !state.seen.insert(job.event.key.clone()) {
            drop(state);
            shared.record(&job, DUPLICATE, vec![("source", text("process"))]);
            return Ok(());
        }
        if state.queue.len() >= QUEUE_LIMIT {
            drop(state);
            shared.record(
                &job,
                DROPPED,
                vec![("detail", text("the notification queue is full"))],
            );
            return Ok(());
        }
        state.queue.push_back(job);
        state.unfinished += 1;
        shared.queued.notify_one();
        if !state.started {
            let shared = Arc::clone(shared);
            // Without a thread the event stays queued, and the next one tries again.
            state.started = thread::Builder::new()
                .name("signalhub-sender".to_owned())
                .spawn(move || shared.run())
                .is_ok();
        }
        Ok(())
    }

    /// Wait until every event has its outcome, and return whether that is so. No line is written
    /// for what is left.
    ///
    /// The first flush fixes the deadline for all of them: `timeout` seconds from then, or
    /// `timeout_seconds` plus [`FLUSH_MARGIN_SECONDS`]. After an interrupt, told by `interrupted` or
    /// taken here from `interrupts`, this flush or every later one waits at most
    /// [`INTERRUPTED_FLUSH_SECONDS`].
    pub fn flush(&self, timeout: Option<f64>, interrupted: bool, interrupts: &Interrupts) -> bool {
        let shared = &self.shared;
        let now = (shared.seams.monotonic)();
        let limit = timeout.unwrap_or(shared.config.timeout_seconds as f64 + FLUSH_MARGIN_SECONDS);
        let mut state = shared.lock();
        let mut left = (*state.flush_deadline.get_or_insert(now + limit) - now).max(0.0);
        if interrupted || state.interrupted {
            left = left.min(INTERRUPTED_FLUSH_SECONDS);
        }
        let end = now + left;
        while state.unfinished > 0 {
            let left = end - (shared.seams.monotonic)();
            if left <= 0.0 {
                return false;
            }
            if interrupts.check().is_err() {
                state.interrupted = true;
                return false;
            }
            let step = Duration::from_secs_f64(left.min(FLUSH_STEP.as_secs_f64()));
            state = shared
                .done
                .wait_timeout(state, step)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

impl fmt::Debug for Notifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Notifier")
            .field("credentials", self.credentials())
            .field("counts", &self.counts())
            .finish_non_exhaustive()
    }
}

/// The circuit breaker. Only the sender's thread uses it.
#[derive(Default)]
struct Breaker {
    failures: u32,
    until: f64,
}

/// The status of an event with the fields of its line, or the class of an exception that ends it.
type Outcome = Result<(&'static str, Fields), &'static str>;

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn inert_reason(&self) -> Option<&'static str> {
        if !self.config.enabled || self.credentials.disabled {
            Some(DISABLED)
        } else if !self.credentials.configured() {
            Some(NOT_CONFIGURED)
        } else {
            None
        }
    }

    fn append(&self, run_id: Option<&str>, fields: Fields) -> bool {
        let mut line = vec![("at".to_owned(), text((self.seams.clock)()))];
        line.extend(fields.into_iter().map(|(name, v)| (name.to_owned(), v)));
        let path = match run_id.filter(|id| plain_name(id)) {
            Some(id) => format!("runs/{id}/{NOTIFICATIONS_LOG}"),
            None => NOTIFICATIONS_LOG.to_owned(),
        };
        append_jsonl_best_effort(&self.runtime_root, path, &Value::Dict(line))
    }

    fn record(&self, job: &Job, status: &'static str, extra: Fields) {
        self.lock().count(status);
        let mut fields = vec![
            ("status", text(status)),
            ("event_type", text(&job.event.event_type)),
            ("idempotency_key", text(&job.event.key)),
        ];
        fields.extend(extra);
        self.append(job.run_id.as_deref(), fields);
    }

    /// The one line of an inert notifier. It counts after it is written.
    fn log_inert(&self, reason: &'static str, run_id: Option<&str>) {
        if std::mem::replace(&mut self.lock().inert_logged, true) {
            return;
        }
        let detail = if reason == NOT_CONFIGURED {
            format!(
                "no SignalHub URL or API key; looked in: {}",
                self.credentials.tried.join(", ")
            )
        } else if self.credentials.disabled {
            let path = self.credentials.disabled_path.as_deref();
            format!("disabled: {}", path.unwrap_or("None"))
        } else {
            "disabled: notifications.enabled is false".to_owned()
        };
        self.append(
            run_id,
            vec![("status", text(reason)), ("detail", text(detail))],
        );
        self.lock().count(reason);
    }

    /// The sender's thread. A panic costs one event, never the thread.
    fn run(&self) {
        let mut breaker = Breaker::default();
        loop {
            let job = self.next_job();
            let sent = catch_unwind(AssertUnwindSafe(|| self.send(&job, &mut breaker)));
            if let Err(class) = sent.unwrap_or(Err("panic")) {
                let detail = text(format!("internal error: {class}"));
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    self.record(&job, FAILED, vec![("detail", detail)]);
                }));
            }
            self.lock().unfinished -= 1;
            self.done.notify_all();
        }
    }

    fn next_job(&self) -> Job {
        let mut state = self.lock();
        loop {
            if let Some(job) = state.queue.pop_front() {
                return job;
            }
            state = self
                .queued
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn send(&self, job: &Job, breaker: &mut Breaker) -> Result<(), &'static str> {
        if (self.seams.monotonic)() < breaker.until {
            self.record(job, SKIPPED, vec![("detail", text("circuit breaker open"))]);
            return Ok(());
        }
        // An exception leaves the breaker as it is.
        let (status, fields) = self.attempts(job)?;
        if status == FAILED {
            breaker.failures += 1;
            if breaker.failures >= BREAKER_FAILURES {
                breaker.until = (self.seams.monotonic)() + BREAKER_SECONDS;
                breaker.failures = 0;
            }
        } else {
            breaker.failures = 0;
        }
        self.record(job, status, fields);
        Ok(())
    }

    fn request(&self, job: &Job) -> Result<Outgoing, WorkflowError> {
        let given = |value: &Option<String>| value.clone().unwrap_or_default();
        let url = given(&self.credentials.url);
        Ok(Outgoing {
            url: format!("{}/api/v1/events", url.trim_end_matches('/')),
            key: given(&self.credentials.key),
            idempotency_key: job.event.key.clone(),
            body: dumps(&job.event.body)?.into_bytes(),
            timeout: Duration::from_secs(self.config.timeout_seconds),
        })
    }

    /// Up to `attempts` tries with a doubling wait between them. No answer, 429 and 5xx are tried
    /// again; any other status outside 2xx, a redirect included, is a rejection.
    fn attempts(&self, job: &Job) -> Outcome {
        let attempts = self.config.attempts.max(1);
        let (mut detail, mut http_status) = (String::new(), None);
        for n in 1..=attempts {
            if n > 1 {
                let factor = 1u64.checked_shl((n - 2) as u32).unwrap_or(u64::MAX);
                (self.seams.sleep)(self.config.retry_seconds.saturating_mul(factor));
            }
            let request = self.request(job).map_err(|e| e.class())?;
            let status = match (self.seams.transport)(&request) {
                Attempt::Answered(status) => status,
                Attempt::Unreachable { reason, status } => {
                    http_status = status.or(http_status);
                    detail = format!("unreachable: {reason}");
                    continue;
                }
                Attempt::Raised(class) => return Err(class),
            };
            http_status = Some(status);
            detail = format!("HTTP {status}");
            if status == 429 || status >= 500 {
                continue;
            }
            let mut fields = vec![
                ("http_status", number(status.into())),
                ("attempts", number(n)),
            ];
            let outcome = match status {
                200..300 => SENT,
                422 if job.recovered => {
                    fields.push(("source", text("server")));
                    DUPLICATE
                }
                422 => {
                    detail.push_str(": the key was used for a different body");
                    CONFLICT
                }
                _ => REJECTED,
            };
            fields.push(("detail", text(detail)));
            return Ok((outcome, fields));
        }
        Ok((
            FAILED,
            vec![
                ("detail", text(detail)),
                (
                    "http_status",
                    http_status.map_or(Value::None, |s| number(s.into())),
                ),
                ("attempts", number(attempts)),
            ],
        ))
    }
}
