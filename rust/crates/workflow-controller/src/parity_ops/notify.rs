//! `notify.pure` and `notify.run`: the functions of `notify` and a scripted notifier, as
//! `adapters/notify_wrappers.py` describes them.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{path_text, py_rglob_star};
use workflow_platform::process::Interrupts;

use super::{text, Args, BadRequest, Op, Outcome};
use crate::notify::{self, Attempt, Credentials, Environment, Occurrence, Outgoing, Resolved};
use crate::value::{dumps, loads, Value};

pub(super) const OPS: &[(&str, Op)] = &[("notify.pure", pure), ("notify.run", run)];

type Bad<T> = Result<T, BadRequest>;

const ROOT: &str = "rt";

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn strings<S: AsRef<str>>(items: &[S]) -> Value {
    Value::List(items.iter().map(|s| string(s.as_ref())).collect())
}

fn optional(value: &Option<String>) -> Value {
    value.clone().map_or(Value::None, Value::Str)
}

fn dict(items: Vec<(&str, Value)>) -> Value {
    Value::Dict(items.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn bad(what: &str, value: impl std::fmt::Debug) -> BadRequest {
    BadRequest(format!("{what}: {value:?}"))
}

/// An optional text of a dict.
fn text_of<'a>(options: &'a Value, name: &str) -> Bad<Option<&'a str>> {
    match options.get(name) {
        None | Some(Value::None) => Ok(None),
        Some(value) => text(value).map(Some),
    }
}

fn integer(value: &Value) -> Bad<u64> {
    match value {
        Value::Int(digits) => digits.parse().map_err(|_| bad("an integer", digits)),
        other => Err(bad("an integer", other)),
    }
}

fn float(value: &Value) -> Bad<f64> {
    match value {
        Value::Float(x) => Ok(*x),
        other => Err(bad("a float", other)),
    }
}

fn flag(options: &Value, name: &str, default: bool) -> bool {
    match options.get(name) {
        Some(Value::Bool(b)) => *b,
        _ => default,
    }
}

fn items(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::List(items)) => items,
        _ => &[],
    }
}

// ---------------------------------------------------------------------------
// The functions.
// ---------------------------------------------------------------------------

/// What a function returned, or `Class: message`.
type Answer = Result<Value, String>;

fn raised(e: &WorkflowError) -> String {
    format!("{}: {}", e.class(), e.message())
}

fn pure(args: &Args) -> Result<Outcome, BadRequest> {
    let mut out = Vec::new();
    for call in items(args.optional(0, "calls")) {
        let [name, args @ ..] = items(Some(call)) else {
            return Err(bad("a call", call));
        };
        out.push(match call_one(text(name)?, args)? {
            Ok(value) => dict(vec![("ok", value)]),
            Err(message) => dict(vec![("raised", string(message))]),
        });
    }
    Ok(Outcome::Value(Value::List(out)))
}

fn call_one(name: &str, args: &[Value]) -> Bad<Answer> {
    let none = &Value::None;
    let at = |i: usize| args.get(i).unwrap_or(none);
    let word = |i: usize| text(at(i));
    let maybe = |i: usize| match at(i) {
        Value::None => Ok(None),
        value => text(value).map(Some),
    };
    let config = |i: usize| Some(at(i)).filter(|v| !matches!(v, Value::None));
    let answer = |result: Result<String, WorkflowError>| result.map(string).map_err(|e| raised(&e));
    let pure = |value: String| Ok(Ok(string(value)));
    match name {
        "tables" => Ok(Ok(tables())),
        "sanitize_context" => pure(notify::sanitize_context(word(0)?)),
        "repository_name" => pure(notify::repository_name(Path::new(word(0)?))),
        "context_for" => pure(notify::context_for(word(0)?, maybe(1)?)),
        "idempotency_key" => pure(notify::idempotency_key(word(0)?, word(1)?, word(2)?)),
        "redact_url" => {
            Ok(Ok(maybe(0)?.map_or(Value::None, |url| {
                string(notify::redact_url(url))
            })))
        }
        "identity" => Ok(answer(notify::identity(&args.iter().collect::<Vec<_>>()))),
        "lifecycle_gate_identity" => Ok(answer(notify::lifecycle_gate_identity(
            word(0)?,
            word(1)?,
            at(2),
            word(3)?,
        ))),
        "branch_gate_identity" => Ok(answer(notify::branch_gate_identity(
            word(0)?,
            at(1),
            word(2)?,
            at(3),
        ))),
        "usage_identity" => Ok(answer(notify::usage_identity(
            word(0)?,
            at(1),
            at(2),
            at(3),
            at(4),
            word(5)?,
        ))),
        "usage_paused_identity" => Ok(answer(notify::usage_paused_identity(
            at(0),
            at(1),
            word(2)?,
            at(3),
            at(4),
        ))),
        "validate_events_mapping" => Ok(match notify::validate_events_mapping(at(0)) {
            Ok((clean, ignored)) => Ok(Value::List(vec![clean, strings(&ignored)])),
            Err(e) => Err(format!("EventsMappingError: {e}")),
        }),
        "resolve" => Ok(notify::resolve(word(0)?, config(1))
            .map(|row| resolved(&row))
            .map_err(|e| raised(&e))),
        "effective_table" => {
            let rows = notify::effective_table(config(0), matches!(at(1), Value::Bool(true)));
            Ok(Ok(Value::List(rows.iter().map(resolved).collect())))
        }
        "build_event" => {
            let event = match event(word(0)?, at(1), None, config(2))? {
                Ok(event) => event,
                Err(e) => return Ok(Err(raised(&e))),
            };
            let sent = dumps(&event.body).map_err(|e| raised(&e));
            Ok(sent.map(|sent| {
                Value::List(vec![
                    string(event.event_type),
                    string(event.key),
                    event.body,
                    string(sent),
                ])
            }))
        }
        "config_dir" => Ok(
            match notify::config_dir(environment(at(0))?.as_ref(), maybe(1)?.map(Path::new)) {
                Ok(path) => Ok(string(path_text(&path))),
                Err(e) => Err(raised(&e)),
            },
        ),
        "find_credentials" => Ok(notify::find_credentials(
            environment(at(0))?.as_ref(),
            maybe(1)?,
            maybe(2)?,
            maybe(3)?.map(Path::new),
        )
        .map(|found| credentials_shown(&found))
        .map_err(|e| raised(&e))),
        other => Err(bad("no such function", other)),
    }
}

fn environment(value: &Value) -> Bad<Option<Environment>> {
    let Value::Dict(items) = value else {
        return Ok(None);
    };
    let pair = |(name, value): &(String, Value)| Ok((name.into(), text(value)?.into()));
    items.iter().map(pair).collect::<Bad<_>>().map(Some)
}

fn tables() -> Value {
    let events = notify::EVENT_TABLE.map(|(name, kind)| (name, string(kind)));
    dict(vec![
        ("events", dict(events.to_vec())),
        ("kinds", strings(&notify::KINDS)),
        (
            "outcomes",
            strings(&[
                notify::SENT,
                notify::DUPLICATE,
                notify::CONFLICT,
                notify::REJECTED,
                notify::FAILED,
                notify::SKIPPED,
                notify::DROPPED,
                notify::NOT_CONFIGURED,
                notify::DISABLED,
            ]),
        ),
        (
            "limits",
            Value::List(vec![
                Value::int(notify::KEY_LIMIT as i64),
                Value::int(notify::QUEUE_LIMIT as i64),
                Value::int(notify::BREAKER_FAILURES.into()),
            ]),
        ),
        (
            "seconds",
            Value::List(vec![
                Value::Float(notify::BREAKER_SECONDS),
                Value::Float(notify::FLUSH_MARGIN_SECONDS),
                Value::Float(notify::INTERRUPTED_FLUSH_SECONDS),
            ]),
        ),
        ("log", string(notify::NOTIFICATIONS_LOG)),
        ("context", string(notify::DEFAULT_CONTEXT)),
        ("lane", string(notify::LANE)),
    ])
}

fn resolved(row: &Resolved) -> Value {
    let sources = dict(vec![
        ("enabled", string(row.sources.enabled)),
        ("category", string(row.sources.category)),
        ("severity", string(row.sources.severity)),
    ]);
    dict(vec![
        ("event_type", string(&row.event_type)),
        ("kind", string(row.kind)),
        ("enabled", Value::Bool(row.enabled)),
        ("category", string(&row.category)),
        ("severity", string(&row.severity)),
        ("sources", sources),
    ])
}

fn event(
    event_type: &str,
    options: &Value,
    title: Option<&str>,
    config: Option<&Value>,
) -> Bad<Result<notify::Event, WorkflowError>> {
    let what = Occurrence {
        repository: text_of(options, "repository")?.unwrap_or("repo"),
        ident: text_of(options, "ident")?.unwrap_or_default(),
        title: text_of(options, "title")?.or(title).unwrap_or_default(),
        work_item: text_of(options, "work_item")?,
        message: text_of(options, "message")?,
        link: text_of(options, "link")?,
        occurred_at: text_of(options, "occurred_at")?,
        metadata: match options.get("metadata") {
            Some(Value::Dict(items)) => items,
            _ => &[],
        },
    };
    Ok(notify::build_event(event_type, &what, config))
}

fn credentials_shown(found: &Credentials) -> Value {
    let key = found.key.as_ref().map(|key| sha256_hex(key.as_bytes()));
    let mut out = vec![
        ("url", optional(&found.url)),
        ("url_source", optional(&found.url_source)),
        ("key", optional(&key)),
        ("key_source", optional(&found.key_source)),
        ("disabled", Value::Bool(found.disabled)),
        ("disabled_path", optional(&found.disabled_path)),
        ("tried", strings(&found.tried)),
        ("warnings", strings(&found.warnings)),
        ("configured", Value::Bool(found.configured())),
    ];
    if let Some(key) = &found.key {
        let shown = format!("{found:?} {found:#?}").contains(key);
        out.push(("shown", Value::Bool(shown)));
    }
    dict(out)
}

// ---------------------------------------------------------------------------
// The notifier.
// ---------------------------------------------------------------------------

/// A semaphore.
#[derive(Default)]
struct Turns(Mutex<usize>, Condvar);

impl Turns {
    fn release(&self) {
        *self.0.lock().unwrap() += 1;
        self.1.notify_all();
    }

    fn acquire(&self) {
        let turns = self.0.lock().unwrap();
        *self.1.wait_while(turns, |turns| *turns == 0).unwrap() -= 1;
    }
}

/// What the notifiers of a scene share with it.
struct Stage {
    /// `None` for the real transport.
    script: Option<Mutex<VecDeque<Value>>>,
    key: String,
    requests: Mutex<Vec<Value>>,
    sleeps: Mutex<Vec<Value>>,
    now: Mutex<f64>,
    tick: f64,
    held: Turns,
    release: Turns,
}

impl Stage {
    fn seams(self: &Arc<Self>) -> notify::Seams {
        let (fake, sleep, monotonic) = (Arc::clone(self), Arc::clone(self), Arc::clone(self));
        notify::Seams {
            transport: if self.script.is_some() {
                Box::new(move |outgoing| fake.answer(outgoing))
            } else {
                notify::https_transport()
            },
            sleep: Box::new(move |s| sleep.sleeps.lock().unwrap().push(Value::int(s as i64))),
            monotonic: Box::new(move || {
                let mut now = monotonic.now.lock().unwrap();
                *now += monotonic.tick;
                *now
            }),
            clock: Box::new(|| "2026-10-12T00:00:00Z".to_owned()),
        }
    }

    fn answer(&self, outgoing: &Outgoing) -> Attempt {
        if !outgoing.idempotency_key.contains("bulk") {
            let headers = dict(vec![
                ("authorization", Value::Bool(outgoing.key == self.key)),
                ("content-type", string("application/json")),
                ("idempotency-key", string(&outgoing.idempotency_key)),
            ]);
            self.requests.lock().unwrap().push(dict(vec![
                ("url", string(&outgoing.url)),
                ("headers", headers),
                ("body", string(String::from_utf8_lossy(&outgoing.body))),
                ("timeout", Value::int(outgoing.timeout.as_secs() as i64)),
            ]));
        }
        let next = |script: &Mutex<VecDeque<Value>>| script.lock().unwrap().pop_front();
        let mut step = self
            .script
            .as_ref()
            .and_then(next)
            .unwrap_or(Value::int(200));
        if let Some(after) = step.get("hold").cloned() {
            step = after;
            self.held.release();
            self.release.acquire();
        }
        let status = |value: &Value| integer(value).ok().and_then(|n| u16::try_from(n).ok());
        if let Some(status) = status(&step) {
            return Attempt::Answered(status);
        }
        if let Some(Value::Str(class)) = step.get("raise") {
            return Attempt::Raised(name(class));
        }
        Attempt::Unreachable {
            reason: name(text(step.get("unreachable").expect("a step")).expect("a class")),
            status: step.get("status").and_then(status),
        }
    }
}

/// The class names that a script may use.
fn name(class: &str) -> &'static str {
    [
        "ConnectionRefusedError",
        "ConnectionResetError",
        "TimeoutError",
        "RuntimeError",
        "gaierror",
        "BadStatusLine",
    ]
    .into_iter()
    .find(|known| *known == class)
    .expect("a class that the scene may use")
}

fn notifier(stage: &Arc<Stage>, scene: &Value, options: &Value) -> Bad<notify::Notifier> {
    let field = |group: &str, name: &str| {
        let own = options.get(group).and_then(|group| group.get(name));
        own.or_else(|| scene.get(group)?.get(name)).cloned()
    };
    let words = |group, name| match field(group, name) {
        None | Some(Value::None) => Ok(None),
        Some(value) => text(&value).map(|text| Some(text.to_owned())),
    };
    let list = |name| -> Bad<Vec<String>> {
        let list = field("credentials", name);
        items(list.as_ref())
            .iter()
            .map(|item| text(item).map(ToOwned::to_owned))
            .collect()
    };
    let truth = |group, name, default| match field(group, name) {
        Some(Value::Bool(b)) => b,
        _ => default,
    };
    let count = |name, default| field("config", name).map_or(Ok(default), |n| integer(&n));
    let config = notify::NotifierConfig {
        enabled: truth("config", "enabled", true),
        url: None,
        api_key_file: None,
        timeout_seconds: count("timeout_seconds", 5)?,
        attempts: count("attempts", 3)?,
        retry_seconds: count("retry_seconds", 2)?,
        events: field("config", "events"),
    };
    let credentials = Credentials {
        url: words("credentials", "url")?,
        url_source: words("credentials", "url_source")?,
        key: words("credentials", "key")?,
        key_source: words("credentials", "key_source")?,
        disabled: truth("credentials", "disabled", false),
        disabled_path: words("credentials", "disabled_path")?,
        tried: list("tried")?,
        warnings: list("warnings")?,
    };
    Ok(notify::Notifier::new(
        config,
        Path::new(ROOT),
        credentials,
        stage.seams(),
    ))
}

fn emit(notifier: &notify::Notifier, options: &Value) -> Bad<()> {
    let [event_type, what] = items(options.get("event")) else {
        return Err(bad("an event", options));
    };
    let event = event(text(event_type)?, what, Some("a title"), None)?
        .map_err(|e| bad("an event", raised(&e)))?;
    notifier.emit(
        event,
        text_of(options, "run_id")?,
        flag(options, "recovered", false),
    );
    Ok(())
}

fn run(args: &Args) -> Result<Outcome, BadRequest> {
    let scene = args.required(0, "scene")?;
    std::fs::create_dir_all(ROOT).map_err(|e| bad("the runtime root", e))?;
    let key = scene.get("credentials").map(|c| text_of(c, "key"));
    let stage = Arc::new(Stage {
        script: scene
            .get("script")
            .map(|script| Mutex::new(items(Some(script)).to_vec().into())),
        key: key.transpose()?.flatten().unwrap_or_default().to_owned(),
        requests: Mutex::default(),
        sleeps: Mutex::default(),
        now: Mutex::new(1000.0),
        tick: scene.get("tick").map_or(Ok(0.0), float)?,
        held: Turns::default(),
        release: Turns::default(),
    });
    let mut current = notifier(&stage, scene, &Value::None)?;
    let mut results = Vec::new();
    for action in items(scene.get("actions")) {
        let [name, options] = items(Some(action)) else {
            return Err(bad("an action", action));
        };
        results.push(act(&stage, scene, &mut current, text(name)?, options)?);
    }
    let taken = |list: &Mutex<Vec<Value>>| Value::List(list.lock().unwrap().clone());
    let now = *stage.now.lock().unwrap();
    Ok(Outcome::Value(dict(vec![
        ("results", Value::List(results)),
        ("sleeps", taken(&stage.sleeps)),
        ("requests", taken(&stage.requests)),
        ("now", Value::Float(now)),
        ("logs", logs()?),
    ])))
}

fn act(
    stage: &Arc<Stage>,
    scene: &Value,
    current: &mut notify::Notifier,
    name: &str,
    options: &Value,
) -> Bad<Value> {
    let option = |name: &str| options.get(name).ok_or_else(|| bad("no option", name));
    match name {
        "new" => *current = notifier(stage, scene, options)?,
        "emit" => emit(current, options)?,
        "flood" => {
            for n in 0..integer(option("count")?)? {
                let what = dict(vec![("ident", string(format!("bulk-{n}")))]);
                let event = Value::List(vec![string("step_done"), what]);
                emit(current, &dict(vec![("event", event)]))?;
            }
        }
        "flush" => {
            let fire = items(options.get("fire")).iter().map(integer);
            let fire = fire.collect::<Bad<Vec<_>>>()?;
            let fire: Vec<u32> = fire.into_iter().map(|n| n as u32).collect();
            let timeout = options.get("timeout").map(float).transpose()?;
            return Ok(Value::Bool(current.flush(
                timeout,
                flag(options, "interrupted", false),
                &Interrupts::at_checks(&fire),
            )));
        }
        "warn" => {
            let mut out = Vec::new();
            notify::warn_once(current, &mut out);
            return Ok(string(String::from_utf8_lossy(&out)));
        }
        "advance" => *stage.now.lock().unwrap() += float(option("seconds")?)?,
        "counts" => {
            let counts = current.counts();
            let counts = counts.into_iter().map(|(k, n)| (k, Value::int(n as i64)));
            return Ok(dict(counts.collect()));
        }
        "inert" => {
            let reason = current.inert_reason().map_or(Value::None, string);
            return Ok(Value::List(vec![reason, Value::Bool(current.active())]));
        }
        "note" => {
            return Ok(Value::Bool(
                current.note_run_opened(text(option("run_id")?)?),
            ))
        }
        "held" => stage.held.acquire(),
        "release" => stage.release.release(),
        other => return Err(bad("no such action", other)),
    }
    Ok(Value::None)
}

fn logs() -> Bad<Value> {
    use std::os::unix::fs::PermissionsExt;
    let below = py_rglob_star(Path::new(ROOT)).into_iter();
    let mut paths: Vec<_> = below.map(|path| Path::new(ROOT).join(path)).collect();
    paths.retain(|path| path.is_file());
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        let all = std::fs::read_to_string(&path).map_err(|e| bad("a log", e))?;
        let mode = std::fs::metadata(&path).map_err(|e| bad("a log", e))?;
        let (mut lines, mut bulk) = (Vec::new(), Vec::<(String, i64)>::new());
        for line in all.lines() {
            if !line.contains("-bulk-") {
                lines.push(string(line));
                continue;
            }
            let read = loads(line).map_err(|_| bad("a line", line))?;
            let status = text(read.get("status").ok_or_else(|| bad("a line", line))?)?;
            match bulk.iter_mut().find(|(known, _)| known == status) {
                Some((_, n)) => *n += 1,
                None => bulk.push((status.to_owned(), 1)),
            }
        }
        let bulk = bulk.into_iter().map(|(k, n)| (k, Value::int(n)));
        let mode = format!("0o{:o}", mode.permissions().mode() & 0o777);
        out.push((
            path_text(&path),
            dict(vec![
                ("mode", string(mode)),
                ("lines", Value::List(lines)),
                ("bulk", Value::Dict(bulk.collect())),
            ]),
        ));
    }
    Ok(Value::Dict(out))
}
