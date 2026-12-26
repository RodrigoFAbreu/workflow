//! The parity shim's operations for what `retention` prints and for `retention_alert` and
//! `retention_alert_json`. `retention_alert_wrappers.py` is their Python side.

use std::path::PathBuf;
use std::process::Command;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_is_file};
use workflow_platform::process::Interrupts;
use workflow_pyvalue::value::Value;

use crate::install::{self, InstallError, Origin};
use crate::parity_compatibility::{bytes_path, dict, list, owned_list, str};
use crate::parity_ops::{Args, BadRequest, Op, Outcome};
use crate::parity_source::encoded;
use crate::release::Release;
use crate::retention::{self, NotAvailable, EXECUTED};
use crate::retention_alert::{
    self as ra, Failure, Measured, ScriptError, ScriptState, ALERT_MODES,
};
use crate::retention_alert_json as raj;
use crate::retention_policy::{PolicyState, State};

type Checked<T> = Result<T, BadRequest>;

pub(crate) const OPS: &[(&str, Op)] = &[
    ("retention_alert.constants", |_| {
        Ok(Outcome::Value(constants()))
    }),
    ("retention_alert.sizes", |args| {
        let sizes = items(args, "counts")?.iter().map(|count| match count {
            Value::Int(digits) => digits
                .parse()
                .map(|count| str(&retention::size(count)))
                .map_err(|_| BadRequest("a count must fit 64 bits".to_owned())),
            _ => Err(BadRequest("a count must be an integer".to_owned())),
        });
        listed(sizes)
    }),
    ("retention_alert.views", |args| {
        listed(items(args, "calls")?.iter().map(view))
    }),
    ("retention_alert.evaluate", |args| {
        listed(items(args, "calls")?.iter().map(evaluate))
    }),
    ("retention_alert.helpers", helpers),
    ("retention_alert.alerts", |args| {
        listed(items(args, "calls")?.iter().map(alert))
    }),
    ("retention_alert.release_calls", |args| {
        let calls = items(args, "calls")?.iter().map(release_call);
        listed(calls)
    }),
];

pub(crate) fn listed(results: impl Iterator<Item = Checked<Value>>) -> Checked<Outcome> {
    Ok(Outcome::Value(Value::List(
        results.collect::<Checked<_>>()?,
    )))
}

pub(crate) fn items<'a>(args: &'a Args, name: &str) -> Checked<&'a [Value]> {
    match args.required(0, name)? {
        Value::List(items) => Ok(items),
        _ => Err(BadRequest(format!("{name} must be a list"))),
    }
}

pub(crate) fn text(value: &Value) -> Checked<&str> {
    match value {
        Value::Str(text) => Ok(text),
        _ => Err(BadRequest("expected a string".to_owned())),
    }
}

/// `call.get(key)`, `None` for a missing key.
pub(crate) fn of<'a>(call: &'a Value, key: &str) -> &'a Value {
    call.get(key).unwrap_or(&Value::None)
}

fn target(call: &Value) -> Checked<PathBuf> {
    match of(call, "target") {
        Value::None => Ok("t".into()),
        target => text(target).map(bytes_path),
    }
}

/// The exceptions that a case makes.
pub(crate) fn class(name: &str) -> Checked<&'static str> {
    [
        "KeyError",
        "OSError",
        "PermissionError",
        "RuntimeError",
        "ValueError",
    ]
    .into_iter()
    .find(|known| *known == name)
    .ok_or_else(|| BadRequest(format!("no such exception {name:?}")))
}

pub(crate) fn raised(error: &WorkflowError) -> Value {
    encoded(Outcome::Exception {
        class: error.class().to_owned(),
        message: error.message().to_owned(),
    })
}

/// A failure that passes the boundaries. A case makes none with a message.
pub(crate) fn passed(failure: Failure) -> Value {
    let class = match failure {
        Failure::Interrupted => "KeyboardInterrupt".to_owned(),
        Failure::Exception(class) => class.to_owned(),
        Failure::Refused(error) => error.class().to_owned(),
    };
    encoded(Outcome::Exception {
        class,
        message: "made by the case".to_owned(),
    })
}

pub(crate) fn value(value: Value) -> Value {
    encoded(Outcome::Value(value))
}

fn lines(found: Result<Vec<String>, WorkflowError>) -> Value {
    match found {
        Ok(found) => value(owned_list(&found)),
        Err(error) => raised(&error),
    }
}

pub(crate) fn refusal(call: &Value) -> Checked<NotAvailable> {
    match of(call, "refusal") {
        Value::List(parts) => match parts.as_slice() {
            [cause, step] => Ok(NotAvailable {
                cause: text(cause)?.to_owned(),
                step: text(step)?.to_owned(),
            }),
            _ => Err(BadRequest("a refusal is [cause, step]".to_owned())),
        },
        _ => Err(BadRequest("refusal must be a list".to_owned())),
    }
}

fn view(call: &Value) -> Checked<Value> {
    let (target, version) = (target(call)?, of(call, "version"));
    let section = |outcome| lines(retention::section(&target, version, &outcome));
    if call.get("refusal").is_some() {
        return Ok(section(retention::Outcome::Refusal(refusal(call)?)));
    }
    let report = of(call, "report");
    let next_step = match retention::next_step(report, version, &target) {
        Ok(step) => value(str(&step)),
        Err(error) => raised(&error),
    };
    Ok(dict([
        (
            "section",
            section(retention::Outcome::Report(report.clone())),
        ),
        ("next_step", next_step),
    ]))
}

fn named_state(call: &Value) -> Checked<PolicyState> {
    let name = text(of(call, "state"))?;
    let found = State::ALL.into_iter().find(|state| state.as_str() == name);
    let found = found.ok_or_else(|| BadRequest(format!("no such state {name:?}")))?;
    let mut state = PolicyState::new(found);
    state.mode = text(of(call, "mode"))?.to_owned();
    state.policy = call.get("policy").cloned();
    state.digest = call.get("digest").and_then(|d| text(d).ok().map(str_of));
    Ok(state)
}

fn str_of(text: &str) -> String {
    text.to_owned()
}

fn measured(result: &Measured) -> Value {
    let int = |number: u64| Value::Int(number.to_string());
    dict([
        ("key", str(result.key)),
        ("status", str(result.status.as_str())),
        ("value", result.value.map_or(Value::None, int)),
        ("limit", int(result.limit)),
        ("lower_bound", Value::Bool(result.lower_bound)),
        ("unknown_age", int(result.unknown_age)),
    ])
}

fn evaluate(call: &Value) -> Checked<Value> {
    let state = named_state(of(call, "state"))?;
    let report = call.get("report").filter(|report| **report != Value::None);
    let target = target(call)?;
    let results = ra::evaluate(&state, report);
    let mut answer = vec![
        ("alerting".to_owned(), Value::Bool(ra::alerting(&state))),
        (
            "results".to_owned(),
            Value::List(results.iter().map(measured).collect()),
        ),
    ];
    let mut add = |key: &str, value| answer.push((key.to_owned(), value));
    if let Some(report) = report {
        add("incomplete", Value::Bool(ra::incomplete(report)));
        let thresholds = state.policy.as_ref().and_then(|p| p.get("thresholds"));
        if let Some(Value::Int(days)) = thresholds.and_then(|t| t.get(ra::AGE_KEY)) {
            let days = days.parse().map_err(|_| BadRequest("days".to_owned()))?;
            let (old, unknown) = ra::aged(report, days);
            let unknown = Value::Int(unknown.to_string());
            add("aged", Value::List(vec![list(&old), unknown]));
        }
        let version = of(call, "version");
        let found = ra::render(&state, &results, report, version, &target);
        add("lines", lines(found));
    }
    Ok(Value::Dict(answer))
}

fn helpers(args: &Args) -> Checked<Outcome> {
    let second = |name, index| match args.required(index, name)? {
        Value::List(items) => Ok(items.as_slice()),
        _ => Err(BadRequest(format!("{name} must be a list"))),
    };
    let origin = ra::moment(&str("2000-01-01T00:00:00Z")).unwrap_or_default();
    let moments = items(args, "moments")?.iter().map(|given| {
        let seconds = ra::moment(given).map(|found| (found - origin) / 1_000_000);
        seconds.map_or(Value::None, |s| Value::Int(s.to_string()))
    });
    let plannable = second("identifiers", 1)?
        .iter()
        .map(|identifier| Ok(Value::Bool(ra::plannable_id(text(identifier)?))));
    let flags = [
        ScriptState::Ok,
        ScriptState::Modified,
        ScriptState::Unchecked,
        ScriptState::NoRelease,
    ];
    let refusals = second("targets", 2)?.iter().map(|given| {
        let path = bytes_path(text(given)?);
        let found = flags.map(|flag| {
            let found = ra::state_refusal(flag, &path);
            found.map_or(Value::None, |r| list(&[&r.cause, &r.step]))
        });
        Ok(Value::List(found.into()))
    });
    Ok(Outcome::Value(dict([
        ("moments", Value::List(moments.collect())),
        ("plannable", Value::List(plannable.collect::<Checked<_>>()?)),
        ("refusals", Value::List(refusals.collect::<Checked<_>>()?)),
    ])))
}

/// What the case's `script_state` gives.
pub(crate) fn given_state(call: &Value) -> Checked<Result<ScriptState, Failure>> {
    Ok(match of(call, "script_state") {
        Value::None => Ok(ScriptState::Ok),
        Value::Str(flag) => Ok(match flag.as_str() {
            "ok" => ScriptState::Ok,
            "modified" => ScriptState::Modified,
            "unchecked" => ScriptState::Unchecked,
            "no_release" => ScriptState::NoRelease,
            _ => return Err(BadRequest(format!("no such script state {flag:?}"))),
        }),
        given => Err(Failure::Exception(class(text(of(given, "raise"))?)?)),
    })
}

/// What the case's `outcome` gives; `None` when the case has none.
fn given_outcome(call: &Value) -> Checked<Option<Result<retention::Outcome, Failure>>> {
    let Some(given) = call.get("outcome") else {
        return Ok(None);
    };
    Ok(Some(if let Some(name) = given.get("raise") {
        Err(Failure::Exception(class(text(name)?)?))
    } else if given.get("refusal").is_some() {
        Ok(retention::Outcome::Refusal(refusal(given)?))
    } else {
        Ok(retention::Outcome::Report(of(given, "report").clone()))
    }))
}

fn alert(call: &Value) -> Checked<Value> {
    let (target, version) = (target(call)?, of(call, "version"));
    let (state, given) = (given_state(call)?, given_outcome(call)?);
    let mut answer = Vec::new();
    for name in ["lines", "document"] {
        let asked = std::cell::RefCell::new(Vec::new());
        let script_state = || {
            asked.borrow_mut().push(str("script_state"));
            state.clone()
        };
        let outcome = || {
            asked.borrow_mut().push(str("outcome"));
            given.clone().unwrap_or(Err(Failure::Exception("KeyError")))
        };
        let found = if name == "lines" {
            match ra::alert_lines(&target, version, script_state, outcome) {
                Ok(found) => value(owned_list(&found)),
                Err(failure) => passed(failure),
            }
        } else {
            rendered(raj::document(&target, version, script_state, outcome))
        };
        answer.push((name.to_owned(), found));
        answer.push((format!("{name}_asked"), Value::List(asked.into_inner())));
    }
    Ok(Value::Dict(answer))
}

fn rendered(found: Result<raj::Document, Failure>) -> Value {
    match found.map(|document| document.render()) {
        Ok(Ok(text)) => value(str(&text)),
        Ok(Err(error)) => raised(&error),
        Err(failure) => passed(failure),
    }
}

/// The release of a call, read when it is asked for.
fn release_of(call: &Value) -> Checked<impl Fn() -> Result<Box<Release>, Failure>> {
    let given = of(call, "release");
    let root = match given {
        Value::Str(root) => Ok(bytes_path(root)),
        _ => Err(class(text(of(given, "raise"))?)?),
    };
    Ok(move || match &root {
        Ok(root) => Ok(Box::new(Release::new(root)?)),
        Err(name) => Err(Failure::Exception(name)),
    })
}

fn installed(call: &Value) -> Value {
    call.get("installed")
        .cloned()
        .unwrap_or_else(|| str("90.3.0"))
}

/// A call of `install.run` of our own world: only the shell is needed.
fn shell(script: &str) -> Checked<Value> {
    let done = Command::new("sh").args(["-c", script]).output();
    let done = done.map_err(|e| BadRequest(e.to_string()))?;
    if !done.status.success() {
        return Err(BadRequest(format!("failed: {script}")));
    }
    let printed = String::from_utf8(done.stdout).map_err(|e| BadRequest(e.to_string()))?;
    Ok(value(str(&printed)))
}

fn release_call(call: &Value) -> Checked<Value> {
    let target = &target(call)?;
    let done = text(of(call, "do"))?;
    if done == "sh" {
        return shell(text(of(call, "script"))?);
    }
    let release_of = release_of(call)?;
    let installed = &installed(call);
    let open_script = || ra::release_script(target, installed, &release_of);
    let never = Interrupts::never();
    let outcome = || ra::checked_fetch(target, open_script, &never);
    Ok(match done {
        "bootstrap" => {
            let release = release_of().map_err(|f| BadRequest(format!("{f:?}")))?;
            let from = Origin {
                release: &release,
                source: &Value::None,
            };
            let profile = match of(call, "profile") {
                Value::None => "runtime",
                profile => text(profile)?,
            };
            let now = Some("2000-01-02T00:00:00Z");
            install::bootstrap(target, from, profile, false, now, &never)
                .map_err(|e: InstallError| BadRequest(format!("{e:?}")))?;
            value(Value::None)
        }
        "script" => match open_script() {
            Ok(script) => value(dict([
                ("script", str(&path_text(script.path()))),
                ("there", Value::Bool(py_is_file(script.path()))),
            ])),
            Err(ScriptError::Refused(found)) => {
                value(dict([("refused", list(&[&found.cause, &found.step]))]))
            }
            Err(ScriptError::Stopped(failure)) => passed(failure),
        },
        "fetch" => match outcome() {
            Ok(retention::Outcome::Report(report)) => {
                value(dict([("report", report), ("refusal", Value::None)]))
            }
            Ok(retention::Outcome::Refusal(found)) => {
                let found = dict([("cause", str(&found.cause)), ("step", str(&found.step))]);
                value(dict([("report", Value::None), ("refusal", found)]))
            }
            Err(failure) => passed(failure),
        },
        "states" => {
            let release = release_of().map_err(|f| BadRequest(format!("{f:?}")))?;
            let states = EXECUTED.map(|path| match ra::script_state(target, &release, path) {
                Ok(state) => dict([("state", str(state.as_str()))]),
                Err(Failure::Exception(class)) => dict([("raises", str(class))]),
                Err(failure) => passed(failure),
            });
            value(Value::List(states.into()))
        }
        "alert" => {
            let script_state = || {
                let release = release_of()?;
                ra::script_state(target, &release, retention::SCRIPT)
            };
            let found = match ra::alert_lines(target, installed, script_state, outcome) {
                Ok(found) => value(owned_list(&found)),
                Err(failure) => passed(failure),
            };
            let document = rendered(raj::document(target, installed, script_state, outcome));
            value(dict([("lines", found), ("document", document)]))
        }
        _ => return Err(BadRequest(format!("unknown call {done:?}"))),
    })
}

fn constants() -> Value {
    let day = Value::Int(ra::DAY.to_string());
    dict([
        ("ALERT_MODES", list(&ALERT_MODES)),
        ("AGE_KEY", str(ra::AGE_KEY)),
        ("DAY", day),
        ("RESERVED_IDS", list(&ra::RESERVED_IDS)),
        ("CAUSE_INCOMPLETE", str(ra::CAUSE_INCOMPLETE)),
        ("CAUSE_MODIFIED", str(ra::CAUSE_MODIFIED)),
        ("CAUSE_UNCHECKED", str(ra::CAUSE_UNCHECKED)),
        ("CAUSE_NO_RELEASE", str(ra::CAUSE_NO_RELEASE)),
        ("STEP_UNCHECKED", str(ra::STEP_UNCHECKED)),
        ("KIND", str(raj::KIND)),
        ("SCHEMA_VERSION", Value::int(raj::SCHEMA_VERSION)),
        ("NOT_APPLICABLE", str(raj::NOT_APPLICABLE)),
        ("NOT_EVALUATED", str(raj::NOT_EVALUATED)),
        ("EVALUATED", str(raj::EVALUATED)),
    ])
}
