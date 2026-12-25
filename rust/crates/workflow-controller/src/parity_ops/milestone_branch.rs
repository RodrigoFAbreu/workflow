//! Operations of `milestone_branch`: one, `milestone_branch.call`, whose first argument names the
//! function. `rust/parity/components/controller/adapters/branch_wrappers.py` is its Python side.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::process::Command;

use workflow_core::pyfmt::conv::PyInt;

use super::{forge, text, Args, BadRequest, Op, Outcome};
use crate::gitrepo;
use crate::milestone_branch::{
    self as mb, BranchError, Context, Gate, HeadPolicy, Outcome as Found, Proceed, Step, WaitError,
    WaitSeams,
};
use crate::pynum::float_repr;
use crate::repo_policy;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("milestone_branch.call", call)];

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<String>) -> Value {
    value.map_or(Value::None, Value::Str)
}

fn strings<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Value {
    let texts = values.into_iter().map(|value| string(value.as_ref()));
    Value::List(texts.collect())
}

fn number(value: &PyInt) -> Value {
    let sign = if value.neg { "-" } else { "" };
    Value::Int(format!("{sign}{}", value.digits))
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Dict(items.map(|(key, value)| (key.to_owned(), value)).into())
}

fn gate(gate: Gate) -> Value {
    let class = mb::classify(&gate).map(str::to_owned);
    let fields = dict([
        ("code", string(gate.code)),
        ("work_item_id", optional(gate.work_item_id)),
        ("branch", optional(gate.branch)),
        ("message", string(gate.message)),
        ("exits", strings(gate.exits)),
        ("merge_method", string(gate.merge_method)),
        ("waitable", Value::Bool(gate.waitable)),
        ("class", optional(class)),
    ]);
    dict([("gate", fields)])
}

fn proceed(found: Proceed) -> Value {
    let fields = dict([
        ("work_item_override", optional(found.work_item_override)),
        ("binding", found.binding.unwrap_or(Value::None)),
        ("action", string(found.action)),
        ("base", optional(found.base)),
        ("stop", Value::Bool(found.stop)),
    ]);
    dict([("proceed", fields)])
}

fn step(found: Step) -> Value {
    match found {
        Step::Record(record) => record,
        Step::Gate(found) => gate(found),
    }
}

fn outcome(found: Found) -> Value {
    match found {
        Found::Proceed(found) => proceed(found),
        Found::Gate(found) => gate(found),
    }
}

fn answer<T>(result: Result<T, BranchError>, shown: impl FnOnce(T) -> Value) -> Outcome {
    result.map_or_else(Outcome::from, |found| Outcome::Value(shown(found)))
}

fn int(value: &Value) -> Result<PyInt, BadRequest> {
    match value {
        Value::Int(digits) => Ok(PyInt {
            neg: digits.starts_with('-'),
            digits: digits.trim_start_matches('-').to_owned(),
        }),
        other => Err(BadRequest(format!("expected a number, not {other:?}"))),
    }
}

fn flag(value: &Value) -> Result<bool, BadRequest> {
    match value {
        Value::Bool(flag) => Ok(*flag),
        other => Err(BadRequest(format!("expected a flag, not {other:?}"))),
    }
}

fn maybe(value: &Value) -> Result<Option<&str>, BadRequest> {
    match value {
        Value::None => Ok(None),
        value => text(value).map(Some),
    }
}

/// The bytes of a text or of `{"hex": ...}`.
fn raw(value: &Value) -> Result<Vec<u8>, BadRequest> {
    let Some(hex) = value.get("hex") else {
        return Ok(text(value)?.as_bytes().to_vec());
    };
    let digits: Vec<char> = text(hex)?.chars().collect();
    let bytes = digits.chunks(2).map(|pair| {
        let pair: String = pair.iter().collect();
        u8::from_str_radix(&pair, 16).map_err(|_| BadRequest("bad hex".to_owned()))
    });
    bytes.collect()
}

/// A sleep that the scene records.
fn sleep(seconds: f64) {
    let done = Command::new("sleep").arg(float_repr(seconds)).status();
    assert!(done.is_ok_and(|status| status.success()), "no sleep");
}

fn acceptance(found: mb::AcceptanceSearch) -> Value {
    dict([
        ("commit", optional(found.commit)),
        ("untrailered", optional(found.untrailered)),
    ])
}

fn declared(found: mb::DeclaredTitle) -> Value {
    dict([
        ("plan_path", optional(found.plan_path)),
        ("title", optional(found.title)),
        ("problem", optional(found.problem)),
    ])
}

fn discovery(found: mb::Discovery) -> Value {
    let excluded = found.excluded.iter();
    dict([
        ("row", string(found.row.name())),
        (
            "prs",
            Value::List(found.prs.into_iter().map(forge::pull_request).collect()),
        ),
        (
            "closed",
            Value::List(found.closed.iter().map(number).collect()),
        ),
        ("excluded", numbered(excluded)),
    ])
}

fn numbered<'a>(items: impl Iterator<Item = &'a (PyInt, String)>) -> Value {
    let items = items.map(|(n, why)| Value::List(vec![number(n), string(why)]));
    Value::List(items.collect())
}

fn notes(found: Option<mb::MilestoneNotes>) -> Value {
    let Some(found) = found else {
        return Value::None;
    };
    let (block, problem) = match found.block {
        None => (None, None),
        Some(Ok(block)) => (Some(block), None),
        Some(Err(problem)) => (None, Some(problem)),
    };
    dict([
        ("status", string(found.status)),
        ("path", string(found.path)),
        ("block", optional(block)),
        ("problem", optional(problem)),
    ])
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    if let Some(outcome) = rootless(name, args)? {
        return Ok(outcome);
    }
    // One second later at every look at the clock.
    let seconds = Cell::new(0);
    let events = RefCell::new(Vec::new());
    let mut ctx = Context::new(
        text(args.required(1, "root")?)?,
        text(args.required(2, "runtime")?)?,
    );
    ctx.clock = Box::new(|| {
        seconds.set(seconds.get() + 1);
        let (minute, second) = (seconds.get() / 60, seconds.get() % 60);
        format!("2026-01-01T00:{minute:02}:{second:02}Z")
    });
    ctx.sleep = Box::new(sleep);
    ctx.events = Some(&events);
    let option = |name| args.optional(usize::MAX, name);
    ctx.auto_merge = option("auto_merge").map(flag).transpose()?.unwrap_or(true);
    ctx.wait_seconds = option("wait_seconds").map(count).transpose()?.unwrap_or(0);
    ctx.poll_seconds = option("poll_seconds").map(count).transpose()?.unwrap_or(30);
    let ctx = &ctx;
    if let Some(outcome) = whole(name, args, ctx, &events)? {
        return Ok(outcome);
    }
    let (key, id) = ("key", text(args.required(3, "id")?)?);
    let any = |index: usize| args.required(index + 4, "argument");
    let arg = |index: usize| text(any(index)?);

    // The functions of the files, and those that need no record.
    let runtime_root = &ctx.runtime_root;
    match name {
        "write_record" => {
            let written = mb::write_record(runtime_root, key, any(0)?, "NOW");
            return Ok(answer(written, |record| record));
        }
        "live_records" => {
            return Ok(answer(mb::live_records(runtime_root, key), Value::Dict));
        }
        "abandoned_records" => {
            let found = mb::abandoned_records(runtime_root, key, id);
            return Ok(answer(found, |found| {
                let found = found.into_iter().map(|(n, record)| {
                    Value::List(vec![number(&n), record.unwrap_or(Value::None)])
                });
                Value::List(found.collect())
            }));
        }
        "retire_abandoned" => {
            let done = mb::retire_abandoned(runtime_root, key, id);
            return Ok(answer(done, |()| Value::None));
        }
        "worktree_state" => return Ok(answer(mb::worktree_state(ctx), |state| state)),
        "committed_state" => return Ok(answer(mb::committed_state(ctx, arg(0)?), |state| state)),
        "find_acceptance_commit" => {
            let found = mb::find_acceptance_commit(ctx, id, arg(0)?, arg(1)?);
            return Ok(answer(found, acceptance));
        }
        "approval_commits" => {
            let found = mb::approval_commits(ctx, id, arg(0)?, arg(1)?);
            return Ok(answer(found, strings));
        }
        "declared_title" => return Ok(answer(mb::declared_title(ctx, id), declared)),
        "title_problem" => return Ok(answer(mb::title_problem(ctx, arg(0)?), optional)),
        "policy_snapshot" => {
            let policy = match repo_policy::read_committed_policy(&ctx.repo_root, arg(0)?) {
                Ok(policy) => policy.expect("a policy"),
                Err(error) => return Ok(error.into()),
            };
            return Ok(Outcome::Value(mb::policy_snapshot(&policy)));
        }
        _ => {}
    }
    let record = match mb::read_record(runtime_root, key, id) {
        Ok(record) => record,
        Err(error) => return Ok(error.into()),
    };
    if name == "read_record" {
        return Ok(Outcome::Value(record.unwrap_or(Value::None)));
    }
    let record = record.ok_or_else(|| BadRequest("no record".to_owned()))?;
    let head = match gitrepo::head_state(&ctx.repo_root, None, false) {
        Ok(head) => head,
        Err(error) => return Ok(error.into()),
    };
    if name == "step" {
        let found = mb::on_bound_branch(ctx, key, &record, &head, None);
        return Ok(answer(found, |found| with_events(outcome(found), &events)));
    }
    // The pull request, for the functions that take one.
    let viewed = |index: usize| match mb::verified_pr(ctx, &record, &int(any(index)?)?) {
        Ok(pr) => Ok(Ok(pr)),
        Err(error) => Ok::<_, BadRequest>(Err(Outcome::from(error))),
    };
    let same = |record| record;
    Ok(match name {
        "observe_branch" => answer(
            mb::observe_branch(ctx, key, &record, &head, flag(any(0)?)?),
            same,
        ),
        "ensure_pushed" => answer(mb::ensure_pushed(ctx, key, &record, arg(0)?), same),
        "discover" => answer(mb::discover(ctx, key, &record), discovery),
        "excluded_prs" => answer(mb::excluded_prs(runtime_root, key, &record), |found| {
            numbered(found.iter())
        }),
        "discover_on_branch" => answer(mb::discover_on_branch(ctx, key, &record, &head), same),
        "verified_pr" => match viewed(0)? {
            Ok(pr) => Outcome::Value(forge::pull_request(pr)),
            Err(outcome) => outcome,
        },
        "milestone_notes" => answer(mb::milestone_notes(ctx, &record, arg(0)?), notes),
        "readiness" => answer(mb::readiness(ctx, key, &record, &head), step),
        "merge_step" => match viewed(0)? {
            Ok(pr) => answer(mb::merge_step(ctx, key, &record, &head, &pr), step),
            Err(outcome) => outcome,
        },
        "squash_on_trunk" => answer(mb::squash_on_trunk(ctx, &record, &int(any(0)?)?), optional),
        "verified_squash" => match viewed(0)? {
            Ok(pr) => answer(
                mb::verified_squash(ctx, &record, &pr, arg(1)?, arg(2)?),
                Value::Bool,
            ),
            Err(outcome) => outcome,
        },
        "squash_content" => answer(
            mb::squash_content(ctx, &record, &int(any(0)?)?, arg(1)?, arg(2)?),
            Value::Bool,
        ),
        "release_wait" => answer(mb::release_wait(ctx, key, &record), step),
        "close_out_on_branch" => answer(mb::close_out_on_branch(ctx, key, &record, &head), outcome),
        "unmerged_commits_gate" => answer(
            mb::unmerged_commits_gate(ctx, &record, arg(0)?, flag(any(1)?)?),
            gate,
        ),
        "gate_merged_before_acceptance" => {
            answer(mb::gate_merged_before_acceptance(ctx, &record, &head), gate)
        }
        "new_pr_problem" => answer(mb::new_pr_problem(ctx, &record), optional),
        "abandon_problems" => answer(mb::abandon_problems(ctx, &record, &head), strings),
        "branch_tip_for_trunk_side" => answer(mb::branch_tip_for_trunk_side(ctx, &record), string),
        "require_not_checked_out_elsewhere" => {
            answer(mb::require_not_checked_out_elsewhere(ctx, &record), |()| {
                Value::None
            })
        }
        _ => return Err(BadRequest(format!("no function {name}"))),
    })
}

fn with_events(outcome: Value, events: &RefCell<Vec<String>>) -> Value {
    dict([("outcome", outcome), ("events", strings(&*events.borrow()))])
}

/// The functions that find the records themselves, below the real key of the repository. The
/// argument for the work item is the requested one here, or null.
fn whole(
    name: &str,
    args: &Args,
    ctx: &Context,
    events: &RefCell<Vec<String>>,
) -> Result<Option<Outcome>, BadRequest> {
    let any = |index: usize| args.required(index, "argument");
    let requested = || maybe(any(3)?);
    let told = |found| with_events(outcome(found), events);
    let list = |found: Vec<Value>| Value::List(found);
    Ok(Some(match name {
        "preflight" => answer(mb::preflight(ctx, requested()?, HeadPolicy::Unread), told),
        "repository_preflight" => answer(mb::repository_preflight(ctx, requested()?), told),
        "waiting_preflight" => waiting(args, ctx, requested()?, events)?,
        "acknowledge" => answer(
            mb::acknowledge(ctx, text(any(3)?)?, text(any(4)?)?),
            |record| with_events(record, events),
        ),
        "verify_post_step" => answer(mb::verify_post_step(ctx, any(3)?, text(any(4)?)?), |()| {
            Value::None
        }),
        "probe" => answer(mb::probe(ctx), |found| {
            let records = found.records.iter().map(|(id, _)| id);
            dict([
                ("records", strings(records)),
                ("policy_committed", Value::Bool(found.policy_committed)),
                ("inactive", Value::Bool(found.inactive())),
            ])
        }),
        "observation" => answer(mb::observation(ctx), |found| found),
        "predict" => answer(mb::predict(ctx, requested()?), |found| {
            found.unwrap_or(Value::None)
        }),
        "binding_entries" => answer(mb::binding_entries(&ctx.runtime_root), list),
        "binding_lines" => answer(mb::binding_lines(&ctx.runtime_root), strings),
        _ => return Ok(None),
    }))
}

/// `waiting_preflight` over a clock that only its sleeps move. The option `interrupt` is the number
/// of the sleep that a Ctrl-C ends.
fn waiting(
    args: &Args,
    ctx: &Context,
    requested: Option<&str>,
    events: &RefCell<Vec<String>>,
) -> Result<Outcome, BadRequest> {
    let interrupt = args.optional(usize::MAX, "interrupt");
    let interrupt = interrupt.map(count).transpose()?;
    let (sleeps, slept) = (Cell::new(0), Cell::new(0.0));
    let waits = RefCell::new(Vec::new());
    let on_wait = |code: &str, deadline: &str| waits.borrow_mut().push(strings([code, deadline]));
    let pause = |seconds: f64| {
        sleeps.set(sleeps.get() + 1);
        sleep(seconds);
        slept.set(slept.get() + seconds);
        if Some(sleeps.get()) == interrupt {
            return Err(mb::keyboard_interrupt());
        }
        Ok(())
    };
    let monotonic = || slept.get();
    let seams = WaitSeams {
        on_wait: Some(&on_wait),
        sleep: Some(&pause),
        monotonic: Some(&monotonic),
    };
    let found = match mb::waiting_preflight(ctx, requested, &seams) {
        Ok(found) => outcome(found),
        Err(WaitError::Interrupted(found)) => {
            let message = found.message();
            dict([(
                "interrupted",
                strings([found.code, found.deadline, message]),
            )])
        }
        Err(WaitError::Raised(error)) => return Ok(error.into()),
    };
    Ok(Outcome::Value(dict([
        ("outcome", found),
        ("events", strings(&*events.borrow())),
        ("waits", Value::List(waits.take())),
    ])))
}

fn count(value: &Value) -> Result<u64, BadRequest> {
    match value {
        Value::Int(digits) => digits.parse().map_err(|_| BadRequest(digits.clone())),
        other => Err(BadRequest(format!("expected a count, not {other:?}"))),
    }
}

/// The functions that need no context.
fn rootless(name: &str, args: &Args) -> Result<Option<Outcome>, BadRequest> {
    let any = |index: usize| args.required(index + 1, "argument");
    let arg = |index: usize| text(any(index)?);
    let value = Outcome::Value;
    Ok(Some(match name {
        "constants" => value(constants()),
        "plan_title" => {
            let plan = raw(any(0)?)?;
            let (title, problem) = match mb::plan_title(&plan) {
                Ok(title) => (Some(String::from_utf8_lossy(title).into_owned()), None),
                Err(problem) => (None, Some(problem)),
            };
            value(Value::List(vec![optional(title), optional(problem)]))
        }
        "squash_body" => {
            let accepted = match (maybe(any(2)?)?, maybe(any(3)?)?) {
                (Some(commit), Some(branch)) => Some((commit, branch)),
                _ => None,
            };
            let more = mb::Body {
                accepted,
                notes_block: maybe(any(4)?)?,
                auto_merge: flag(any(5)?)?,
            };
            value(string(mb::squash_body(arg(0)?, maybe(any(1)?)?, &more)))
        }
        "invert_branch" => value(optional(mb::invert_branch(arg(0)?, arg(1)?))),
        "forge_repository_of" => value(optional(mb::forge_repository_of(maybe(any(0)?)?))),
        "repo_key" => answer(mb::repo_key(Path::new(arg(0)?)), string),
        "stops_after_close" => value(Value::Bool(mb::stops_after_close(any(0)?))),
        "release_text" => answer(mb::release_text(any(0)?), string),
        "merge_release_text" => answer(mb::merge_release_text(any(0)?), string),
        _ => return Ok(None),
    }))
}

fn constants() -> Value {
    let mut transitions: Vec<Value> = mb::transitions()
        .map(|(from, to)| Value::List(vec![string(from.unwrap_or("")), string(to)]))
        .collect();
    transitions.sort_by_key(|pair| format!("{pair:?}"));
    let class = |code, waitable| {
        let gate = Gate {
            code,
            work_item_id: None,
            branch: None,
            message: String::new(),
            exits: Vec::new(),
            merge_method: repo_policy::MERGE_METHOD_MERGE,
            waitable,
        };
        optional(mb::classify(&gate).map(str::to_owned))
    };
    let mut codes: Vec<&str> = mb::gate_codes().collect();
    codes.sort_unstable();
    let gates = codes.into_iter().map(|code| {
        let occurrence = mb::gate_occurrence(code).map(str::to_owned);
        let fields = vec![class(code, false), class(code, true), optional(occurrence)];
        (code.to_owned(), Value::List(fields))
    });
    let sorted = |names: &[&str]| {
        let mut names = names.to_vec();
        names.sort_unstable();
        strings(names)
    };
    dict([
        ("STATES", sorted(mb::STATES)),
        ("NON_TERMINAL_STATES", sorted(mb::NON_TERMINAL_STATES)),
        ("REFUSAL_STATES", sorted(mb::REFUSAL_STATES)),
        ("TERMINAL_STATES", sorted(mb::TERMINAL_STATES)),
        ("CLOSE_OUT_STATES", sorted(mb::CLOSE_OUT_STATES)),
        ("PLAN_STAGE_PHASES", sorted(mb::PLAN_STAGE_PHASES)),
        ("transitions", Value::List(transitions)),
        ("gates", Value::Dict(gates.collect())),
        ("MERGE_ATTEMPTS", Value::Int(mb::MERGE_ATTEMPTS.to_string())),
        ("MERGEABLE_STATES", strings(mb::MERGEABLE_STATES)),
        ("HAND_RELEASE", string(mb::HAND_RELEASE)),
        ("DISPOSITIONS", strings(mb::DISPOSITIONS)),
        ("STATE_REL_PATH", string(mb::STATE_REL_PATH)),
    ])
}
