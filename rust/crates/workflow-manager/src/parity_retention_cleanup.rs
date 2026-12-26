//! The parity shim's operations for `retention_cleanup`, `retention_run` and the arguments of
//! `retention_unattended`. `retention_cleanup_wrappers.py` is their Python side.

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_platform::process::Interrupts;
use workflow_pyvalue::value::Value;

use crate::parity_compatibility::{bytes_path, dict, list, optional, owned_list, str};
use crate::parity_ops::{BadRequest, Op, Outcome};
use crate::parity_retention_alert::{
    class, given_state, items, listed, of, passed, raised, refusal, text, value,
};
use crate::parity_retention_policy::state_of;
use crate::release::Release;
use crate::retention_alert::{Failure, ScriptError};
use crate::retention_cleanup::{self as cleanup, Action, Item, Numbers, Plan, Refusal, Stop};
use crate::retention_policy;
use crate::retention_run::{self as run, Call, Event, ObserverError, Settings};
use crate::retention_unattended::argument_refusal;

type Checked<T> = Result<T, BadRequest>;

pub(crate) const OPS: &[(&str, Op)] = &[
    ("retention_cleanup.constants", |_| {
        Ok(Outcome::Value(constants()))
    }),
    ("retention_cleanup.plans", |args| {
        listed(items(args, "calls")?.iter().map(plan))
    }),
    ("retention_cleanup.confirmations", |args| {
        let digest = args.required(1, "digest")?;
        let holds = |given| {
            let holds = cleanup::confirmation_holds(given, text(digest)?);
            Ok(Value::Bool(holds))
        };
        listed(items(args, "texts")?.iter().map(holds))
    }),
    ("retention_cleanup.arguments", |args| {
        listed(items(args, "calls")?.iter().map(arguments))
    }),
    ("retention_cleanup.preflights", |args| {
        listed(items(args, "calls")?.iter().map(preflight))
    }),
    ("retention_cleanup.forms", |args| {
        let forms = |given| {
            let given = text(given)?;
            let form = |call| {
                let words = run::argv_for(call, given, given.as_ref());
                let words = words.iter().map(|word| str(&word.to_string_lossy()));
                Value::List(words.collect())
            };
            let forms = [Call::Archive, Call::Verify, Call::Remove].map(form);
            Ok(Value::List(forms.into()))
        };
        listed(items(args, "texts")?.iter().map(forms))
    }),
    ("retention_cleanup.holds", |args| {
        listed(items(args, "calls")?.iter().map(holds))
    }),
    ("retention_cleanup.runs", |args| {
        listed(items(args, "calls")?.iter().map(runs))
    }),
];

pub(crate) fn int(number: impl ToString) -> Value {
    Value::Int(number.to_string())
}

pub(crate) fn number(given: &Value) -> Checked<u64> {
    match given {
        Value::Int(digits) => digits.parse().map_err(|_| BadRequest(digits.clone())),
        _ => Err(BadRequest("expected a number".to_owned())),
    }
}

fn is_true(call: &Value, key: &str) -> bool {
    matches!(of(call, key), Value::Bool(true))
}

pub(crate) fn path(call: &Value, key: &str) -> Checked<PathBuf> {
    text(of(call, key)).map(bytes_path)
}

fn constants() -> Value {
    dict([
        (
            "CLEANUP_FROM",
            Value::List(cleanup::CLEANUP_FROM.map(int).into()),
        ),
        ("CAP", int(cleanup::CAP)),
        ("COUNTED", list(&cleanup::COUNTED)),
        ("LOWERED", list(&cleanup::LOWERED)),
        ("CLEANUP_MODES", list(&cleanup::CLEANUP_MODES)),
        ("GIT_TIMEOUT_SECONDS", int(cleanup::GIT_TIMEOUT.as_secs())),
        ("PROBLEM_LIMIT", int(cleanup::PROBLEM_LIMIT)),
        ("BY_HAND", str(cleanup::BY_HAND)),
        ("CALL_TIMEOUT_SECONDS", int(run::CALL_TIMEOUT.as_secs())),
        ("MESSAGE_LIMIT", int(run::MESSAGE_LIMIT)),
        ("UNDO_WARNING", str(run::UNDO_WARNING)),
    ])
}

fn numbers(given: &Numbers) -> Value {
    let entries = given.iter();
    Value::Dict(
        entries
            .map(|(key, number)| ((*key).to_owned(), int(number)))
            .collect(),
    )
}

fn plan(call: &Value) -> Checked<Value> {
    let state = state_of(of(call, "state"))?;
    let plan = cleanup::select(&state, of(call, "report"));
    let extra = match of(call, "extra") {
        Value::List(lines) => lines
            .iter()
            .map(|line| text(line).map(str::to_owned))
            .collect::<Checked<_>>()?,
        _ => Vec::new(),
    };
    let target = match of(call, "target") {
        Value::None => "t".into(),
        target => bytes_path(text(target)?),
    };
    let taken = plan.items.iter().map(|item| {
        dict([
            ("work_item_id", str(&item.work_item_id)),
            ("action", str(item.action.as_str())),
            ("bytes", int(item.bytes)),
        ])
    });
    let skipped = plan.skipped.iter().map(|(id, why)| list(&[id, why]));
    let digest = cleanup::plan_digest(&plan);
    Ok(dict([
        ("repository", str(&plan.repository)),
        ("policy_digest", str(&plan.policy_digest)),
        ("mode", str(&plan.mode)),
        ("thresholds", numbers(&plan.thresholds)),
        ("before", numbers(&plan.before)),
        ("after", numbers(&plan.after)),
        ("reached", list(&plan.reached)),
        ("candidates", int(plan.candidates)),
        ("items", Value::List(taken.collect())),
        ("skipped", Value::List(skipped.collect())),
        ("outcome", optional(plan.outcome.map(|o| o.as_str()))),
        ("unknown_age", int(plan.unknown_age)),
        ("kept", owned_list(&plan.kept)),
        ("keep_recent", int(plan.keep_recent)),
        ("engine_keep", int(plan.engine_keep)),
        ("digest", str(&digest)),
        (
            "lines",
            owned_list(&cleanup::preview_lines(&plan, &target, &extra)),
        ),
    ]))
}

fn arguments(call: &Value) -> Checked<Value> {
    let confirm = match of(call, "confirm") {
        Value::None => None,
        confirm => Some(text(confirm)?),
    };
    let found = argument_refusal(
        &path(call, "target")?,
        confirm,
        is_true(call, "unattended"),
        is_true(call, "json"),
    );
    Ok(found.map_or(Value::None, |found| list(&[&found.cause, &found.step])))
}

/// The refusal, or how far the checks came: the case gives no script.
fn preflight(call: &Value) -> Checked<Value> {
    let asked = RefCell::new(Vec::new());
    let ask = |name: &str| asked.borrow_mut().push(str(name));
    let state = given_state(call)?;
    let script = match of(call, "script").get("raise") {
        Some(name) => ScriptError::Stopped(Failure::Exception(class(text(name)?)?)),
        None => ScriptError::Refused(refusal(of(call, "script"))?),
    };
    let record_refusal = match of(call, "record_refusal") {
        Value::None => None,
        _ => {
            let given = refusal(&dict([("refusal", of(call, "record_refusal").clone())]))?;
            Some(move || -> Result<Refusal, Failure> {
                ask("record_refusal");
                Ok(Refusal {
                    cause: given.cause.clone(),
                    step: given.step.clone(),
                })
            })
        }
    };
    let found = cleanup::preflight::<Box<Release>, Failure>(
        &path(call, "target")?,
        of(call, "version"),
        || {
            ask("script_state");
            state.clone()
        },
        || {
            ask("open_script");
            Err(script.clone())
        },
        record_refusal
            .as_ref()
            .map(|f| f as &dyn Fn() -> Result<Refusal, Failure>),
        is_true(call, "unattended"),
        &Interrupts::never(),
    );
    let found = match found {
        Ok(_) => return Err(BadRequest("the case gave no script".to_owned())),
        Err(Stop::Refusal(found)) => value(list(&[&found.cause, &found.step])),
        Err(Stop::Raised(failure)) => passed(failure),
    };
    Ok(dict([
        ("asked", Value::List(asked.into_inner())),
        ("found", found),
    ]))
}

fn holds(call: &Value) -> Checked<Value> {
    let extra = match of(call, "extra") {
        Value::Bool(extra) => Some(*extra),
        _ => None,
    };
    let extra = extra.map(|extra| move |_: &retention_policy::PolicyState| extra);
    Ok(Value::Bool(run::policy_holds(
        &path(call, "target")?,
        text(of(call, "digest"))?,
        is_true(call, "unattended"),
        extra
            .as_ref()
            .map(|f| f as &dyn Fn(&retention_policy::PolicyState) -> bool),
    )))
}

fn given_plan(call: &Value, target: &std::path::Path) -> Checked<Plan> {
    let Value::List(given) = of(call, "items") else {
        return Err(BadRequest("items must be a list".to_owned()));
    };
    let item = |given: &Value| {
        let Value::List(parts) = given else {
            return Err(BadRequest("an item is a list".to_owned()));
        };
        let [id, only, bytes] = parts.as_slice() else {
            return Err(BadRequest("an item has three parts".to_owned()));
        };
        Ok(Item {
            work_item_id: text(id)?.to_owned(),
            action: match only {
                Value::Bool(true) => Action::RemoveOnly,
                _ => Action::ArchiveThenRemove,
            },
            bytes: number(bytes)?,
        })
    };
    let digest = match of(call, "digest") {
        Value::None => retention_policy::load(target).digest.unwrap_or_default(),
        digest => text(digest)?.to_owned(),
    };
    Ok(Plan {
        repository: "o/r".to_owned(),
        policy_digest: digest,
        mode: "cleanup".to_owned(),
        thresholds: Vec::new(),
        before: Vec::new(),
        after: Vec::new(),
        reached: Vec::new(),
        candidates: 0,
        items: given.iter().map(item).collect::<Checked<_>>()?,
        skipped: Vec::new(),
        outcome: None,
        unknown_age: 0,
        kept: Vec::new(),
        keep_recent: 0,
        engine_keep: 0,
    })
}

/// One run with everything that a caller sees of it: the lines, the events and the result.
fn runs(call: &Value) -> Checked<Value> {
    let target = path(call, "target")?;
    let plan = given_plan(call, &target)?;
    let events = RefCell::new(Vec::new());
    let observer = of(call, "observer");
    let fails_at = match observer.get("at") {
        Some(at) => number(at)?,
        None => 0,
    };
    let failure = ObserverError {
        cause: observer
            .get("cause")
            .map_or(Ok(""), text)
            .map(str::to_owned)?,
        step: match observer.get("step") {
            None | Some(Value::None) => None,
            Some(step) => Some(text(step)?.to_owned()),
        },
    };
    let mut observe = |event: &Event| {
        let mut events = events.borrow_mut();
        events.push(Value::List(vec![
            str(event.step.as_str()),
            str(event.item_id),
            str(event.result.as_str()),
            optional(event.engine_code),
            optional(event.text),
        ]));
        if events.len() as u64 == fails_at {
            return Err(failure.clone());
        }
        Ok(())
    };
    let mut lines = Vec::new();
    let stops_at = match of(call, "stops_at") {
        Value::None => 0,
        at => number(at)?,
    };
    let mut emit = |line: &str| {
        lines.push(str(line));
        if lines.len() as u64 == stops_at {
            let full = std::io::Error::from_raw_os_error(28);
            return Err(workflow_core::pyfmt::os::oserror(&full, None, None));
        }
        Ok::<(), WorkflowError>(())
    };
    let script = path(call, "script")?;
    let done = run::run(
        &target,
        &plan,
        &script,
        Settings {
            unattended: is_true(call, "unattended"),
            observer: match observer {
                Value::None => None,
                _ => Some(&mut observe),
            },
            audit_where: match of(call, "audit_where") {
                Value::None => "",
                place => text(place)?,
            },
            closing: match of(call, "closing") {
                Value::None => None,
                closing => Some(text(closing)?),
            },
            timeout: match of(call, "timeout") {
                Value::None => run::CALL_TIMEOUT,
                seconds => Duration::from_secs(number(seconds)?),
            },
        },
        &mut emit,
        &Interrupts::never(),
    );
    let found = match &done {
        Ok(done) => value(report(done)),
        Err(error) => raised(error),
    };
    Ok(dict([
        ("lines", Value::List(lines)),
        ("events", Value::List(events.into_inner())),
        ("result", found),
    ]))
}

fn report(done: &run::Report) -> Value {
    let calls = done
        .calls
        .iter()
        .map(|(call, id)| list(&[call.as_str(), id]));
    let stop = done.stop.as_ref().map_or(Value::None, |stop| {
        dict([
            ("step", str(stop.step.as_str())),
            ("item_id", str(&stop.item_id)),
            ("engine_code", optional(stop.engine_code.as_deref())),
            ("error", str(&stop.error)),
        ])
    });
    dict([
        ("exit_code", int(done.exit_code)),
        ("done", int(done.done)),
        ("total", int(done.total)),
        ("started", Value::Bool(done.started)),
        ("error", optional(done.error.as_deref())),
        ("next_step", optional(done.next_step.as_deref())),
        ("calls", Value::List(calls.collect())),
        ("stop", stop),
        ("audit_error", optional(done.audit_error.as_deref())),
    ])
}
