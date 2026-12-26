//! The parity shim's operations for `retention_prune` and the audit file of
//! `retention_unattended`. `retention_prune_wrappers.py` is their Python side.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupts;
use workflow_pyvalue::value::Value;

use crate::parity_compatibility::{dict, list, optional, owned_list, str};
use crate::parity_ops::{BadRequest, Op, Outcome};
use crate::parity_retention_alert::{items, listed, of, raised, text, value};
use crate::parity_retention_cleanup::{int, number, path};
use crate::retention_policy;
use crate::retention_prune::{self as prune, Event, Form, Limits, PrunePlan, Settings};
use crate::retention_run::{ObserverError, CALL_TIMEOUT};
use crate::retention_unattended::Environment;

type Checked<T> = Result<T, BadRequest>;

pub(crate) const OPS: &[(&str, Op)] = &[
    ("retention_prune.selections", |args| {
        listed(items(args, "calls")?.iter().map(selection))
    }),
    ("retention_prune.differences", |args| {
        listed(items(args, "calls")?.iter().map(difference))
    }),
    ("retention_prune.phases", |args| {
        listed(items(args, "calls")?.iter().map(phase))
    }),
    ("retention_prune.places", |_| {
        let environment = Environment::of_process();
        let paths = [environment.audit_path(), environment.archive_store()];
        let paths: Result<Vec<_>, _> = paths.into_iter().collect();
        let paths = paths.map_err(|error| BadRequest(error.to_string()))?;
        Ok(Outcome::Value(Value::List(
            paths.iter().map(|path| str(&path_text(path))).collect(),
        )))
    }),
];

fn skipped(plan: &PrunePlan) -> Value {
    let skipped = plan.skipped.iter().map(|(id, why)| list(&[id, why]));
    Value::List(skipped.collect())
}

fn selection(call: &Value) -> Checked<Value> {
    let limits = Limits::of(of(call, "unattended"));
    let digest = text(of(call, "digest"))?;
    let plan = match prune::select(of(call, "report"), limits, digest) {
        Ok(plan) => plan,
        Err(error) => return Ok(raised(&error)),
    };
    let entries = plan.entries.iter().map(|entry| {
        Value::List(vec![
            str(entry.id.as_str()),
            Value::Int(entry.age_days.clone()),
            str(&entry.modified),
        ])
    });
    let root = OsStr::new(text(of(call, "root"))?);
    let applies = plan.entries.iter().map(|entry| Form::Apply(&entry.id));
    let forms = Form::dry_run(&plan).into_iter().chain(applies);
    let argv = forms.map(|form| {
        let words = prune::argv_for(form, limits.ttl_days, root);
        let words = words.iter().map(|word| str(&word.to_string_lossy()));
        Value::List(words.collect())
    });
    Ok(value(dict([
        ("repository", str(&plan.repository)),
        ("policy_digest", str(&plan.policy_digest)),
        ("ttl_days", int(limits.ttl_days)),
        ("cap", int(limits.cap)),
        ("entries", Value::List(entries.collect())),
        ("skipped", skipped(&plan)),
        ("capped", int(plan.capped)),
        ("digest", str(&prune::prune_digest(&plan))),
        ("argv", Value::List(argv.collect())),
    ])))
}

/// A plan of these ids, in this order.
fn planned(ids: &[Value], ttl_days: u64) -> Checked<PrunePlan> {
    let gone = dict([("present", Value::Bool(false))]);
    let finished = ids.iter().map(|id| {
        dict([
            ("work_item_id", id.clone()),
            ("review_folder", gone.clone()),
        ])
    });
    let archives = ids.iter().enumerate().map(|(n, id)| {
        dict([
            ("work_item_id", id.clone()),
            ("item", str("finished")),
            ("age_days", int(ttl_days + 1)),
            ("modified", str(&format!("{n:04}"))),
        ])
    });
    let report = dict([
        ("finished", Value::List(finished.collect())),
        ("archives", Value::List(archives.collect())),
    ]);
    let limits = Limits { ttl_days, cap: 100 };
    prune::select(&report, limits, "").map_err(|error| BadRequest(error.to_string()))
}

fn difference(call: &Value) -> Checked<Value> {
    let ttl = match of(call, "ttl") {
        Value::None => 30,
        ttl => number(ttl)?,
    };
    let ids = match of(call, "ids") {
        Value::List(ids) => ids.as_slice(),
        _ => return Err(BadRequest("ids must be a list".to_owned())),
    };
    let plan = planned(ids, ttl)?;
    let form = match of(call, "apply") {
        Value::None => Form::dry_run(&plan),
        id => {
            let id = text(id)?;
            let entry = plan.entries.iter().find(|entry| entry.id.as_str() == id);
            entry.map(|entry| Form::Apply(&entry.id))
        }
    };
    let form = form.ok_or_else(|| BadRequest("the id is not planned".to_owned()))?;
    let found = prune::difference(of(call, "document"), form, ttl);
    Ok(optional(found.as_deref()))
}

/// One phase with everything that a caller sees of it: the lines, the events and the result.
fn phase(call: &Value) -> Checked<Value> {
    let target = path(call, "target")?;
    let digest = match of(call, "digest") {
        Value::None => retention_policy::load(&target).digest.unwrap_or_default(),
        digest => text(digest)?.to_owned(),
    };
    let events = RefCell::new(Vec::new());
    let observer = of(call, "observer");
    let fails_at = observer.get("at").map_or(Ok(0), number)?;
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
            optional(event.item_id),
            str(event.result.as_str()),
            optional(event.engine_code),
            optional(event.text),
            optional(event.plan_digest),
        ]));
        match events.len() as u64 == fails_at {
            true => Err(failure.clone()),
            false => Ok(()),
        }
    };
    let stops_at = match of(call, "stops_at") {
        Value::None => 0,
        at => number(at)?,
    };
    let mut lines = Vec::new();
    let mut emit = |line: &str| {
        lines.push(str(line));
        if lines.len() as u64 == stops_at {
            let full = std::io::Error::from_raw_os_error(28);
            return Err(workflow_core::pyfmt::os::oserror(&full, None, None));
        }
        Ok::<(), WorkflowError>(())
    };
    let script = path(call, "script")?;
    let done = prune::run_phase(
        &target,
        Limits::of(of(call, "limits")),
        &digest,
        &script,
        Settings {
            observer: match observer {
                Value::None => None,
                _ => Some(&mut observe),
            },
            audit_where: match of(call, "audit_where") {
                Value::None => "",
                place => text(place)?,
            },
            timeout: match of(call, "timeout") {
                Value::None => CALL_TIMEOUT,
                seconds => Duration::from_secs(number(seconds)?),
            },
        },
        &mut emit,
        &Interrupts::never(),
    );
    let found = match &done {
        Ok(done) => value(result(done)),
        Err(error) => raised(error),
    };
    Ok(dict([
        ("lines", Value::List(lines)),
        ("events", Value::List(events.into_inner())),
        ("result", found),
    ]))
}

fn result(done: &prune::PruneResult) -> Value {
    let plan = done.plan.as_ref();
    let results = done.results.iter().map(|archive| {
        dict([
            ("id", str(archive.id.as_str())),
            ("result", str(archive.result.as_str())),
            ("engine_code", optional(archive.engine_code.as_deref())),
            ("error", optional(archive.error.as_deref())),
        ])
    });
    let stop = done.stop.as_ref();
    let calls = done
        .calls
        .iter()
        .map(|(form, ids)| Value::List(vec![str(form), owned_list(ids)]));
    dict([
        ("outcome", str(done.outcome.as_str())),
        (
            "planned",
            plan.map_or(Value::None, |plan| list(&plan.ids().collect::<Vec<_>>())),
        ),
        ("skipped", plan.map_or(Value::None, skipped)),
        ("digest", optional(done.digest.as_deref())),
        ("results", Value::List(results.collect())),
        (
            "stop",
            stop.map_or(Value::None, |stop| {
                dict([
                    ("step", str(stop.step.as_str())),
                    ("item_id", optional(stop.item_id.as_deref())),
                    ("engine_code", optional(stop.engine_code.as_deref())),
                    ("error", str(&stop.error)),
                ])
            }),
        ),
        ("error", optional(stop.map(|stop| stop.error.as_str()))),
        (
            "next_step",
            optional(stop.map(|stop| stop.next_step.as_str())),
        ),
        ("apply_attempted", Value::Bool(done.apply_attempted)),
        ("audit_error", optional(done.audit_error.as_deref())),
        ("calls", Value::List(calls.collect())),
        ("done", int(done.done())),
    ])
}
