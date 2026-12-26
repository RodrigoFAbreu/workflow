//! The operation of the guarded run of the bundle generator: `generator_run.run`, a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/generator_run_wrappers.py` is the Python side and describes
//! the values.

use workflow_core::git::Timeout;
use workflow_platform::process::Interrupts;

use super::codex_review_role::{interrupts_of, refusal, scripted};
use super::contract::dict;
use super::functional::{
    answered, field, items, number, optional_text, string, strings, Answer, Failure,
};
use super::functional_run::{path, shell};
use super::host::failed;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::functional_review::ReviewError as Raising;
use crate::generator_run::{
    self as generator, Generation, GeneratorError, GeneratorRefused, Landed,
};
use crate::value::Value;
use workflow_core::errors::WorkflowError;

pub(super) const OPS: &[(&str, Op)] = &[("generator_run.run", calls)];

type Named = (&'static str, Value);

fn stage(value: &Value) -> Result<generator::Stage, BadRequest> {
    let name = text(value)?;
    let found = generator::Stage::ALL
        .into_iter()
        .find(|stage| stage.name() == name);
    found.ok_or_else(|| BadRequest(format!("no stage {name}")))
}

/// The commit of a revision in the repository.
fn commit(root: &Value, revision: &Value) -> Answer<Option<String>> {
    if let Value::None = revision {
        return Ok(None);
    }
    let script = format!(
        "git -C '{}' rev-parse --verify '{}'",
        text(root)?,
        text(revision)?
    );
    match shell(&script)? {
        Value::Str(id) => Ok(Some(id.trim().to_owned())),
        _ => Err(BadRequest("no commit".to_owned()).into()),
    }
}

fn base(root: &Value, revision: &Value) -> Answer<String> {
    commit(root, revision)?.ok_or_else(|| BadRequest("a base is a revision".to_owned()).into())
}

/// The outcome of a call of the module.
fn ended(done: Result<Value, GeneratorError>) -> Result<Named, BadRequest> {
    match done {
        Ok(value) => Ok(("ok", value)),
        Err(GeneratorError::Refused(error)) => Ok(refusal(
            GeneratorRefused::CODE,
            error.message(),
            error.evidence,
        )),
        Err(GeneratorError::Raised(error)) => answered(Err(Raising::Raised(error).into())),
        Err(GeneratorError::Interrupted) => answered(Err(Raising::Interrupted.into())),
    }
}

/// An error of a scripted step for the module.
fn thrown(failure: Failure) -> GeneratorError {
    match failed(failure) {
        Raising::Raised(error) => GeneratorError::Raised(error),
        Raising::Interrupted => GeneratorError::Interrupted,
        Raising::Refused(error) => {
            let error = WorkflowError::stdlib("BadCase", format!("{error:?}"));
            GeneratorError::Raised(error.into())
        }
    }
}

fn run(given: &Value, interrupts: &Interrupts) -> Answer {
    let named = field(given, "root");
    let root = path(named)?;
    let base_commit = base(named, field(given, "base"))?;
    let landed = match field(given, "landed") {
        Value::None => None,
        range => {
            let [from, to] = items(range)? else {
                return Err(BadRequest("landed: BASE, HEAD".to_owned()).into());
            };
            Some((base(named, from)?, commit(named, to)?))
        }
    };
    let timeout = match field(given, "timeout") {
        Value::None => generator::TIMEOUT,
        seconds => Timeout::Int(number(seconds)?.unsigned_abs()),
    };
    let ownership_tag = optional_text(field(given, "tag"))?;
    let generation = Generation {
        root: &root,
        stage: stage(field(given, "stage"))?,
        base_commit: &base_commit,
        work_item_id: text(field(given, "work_item"))?,
        landed: landed.as_ref().map(|(base, head)| Landed {
            base,
            head: head.as_deref(),
        }),
        timeout,
        ownership_tag: ownership_tag.as_deref(),
        interrupts,
    };
    let mut events = Vec::new();
    let mut on_progress = |name: &str| {
        events.push(string(name));
        let step = field(given, "progress").get(name);
        step.map_or(Ok(()), scripted).map_err(thrown)
    };
    let done = generator::run(&generation, &mut on_progress).map(|run| {
        dict(vec![
            ("returncode", Value::int(run.returncode)),
            ("stdout_tail", string(run.stdout_tail)),
            ("stderr_tail", string(run.stderr_tail)),
        ])
    });
    Ok(dict(vec![
        ("ended", dict(vec![ended(done)?])),
        ("events", Value::List(events)),
    ]))
}

fn constants() -> Value {
    let Timeout::Float(seconds) = generator::TIMEOUT else {
        return Value::None;
    };
    dict(vec![
        (
            "CAUSES",
            strings(&generator::CAUSES.map(generator::Cause::name)),
        ),
        (
            "STAGES",
            strings(&generator::Stage::ALL.map(generator::Stage::name)),
        ),
        ("TIMEOUT_SECONDS", Value::Float(seconds)),
        ("TAIL_BYTES", Value::int(generator::TAIL_BYTES as i64)),
    ])
}

/// One of the three checks.
fn check(name: &str, args: &[Value]) -> Answer<Result<(), GeneratorError>> {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let interrupts = Interrupts::never();
    let root = path(any(0))?;
    Ok(match name {
        "landing" => {
            let (base, head) = (base(any(0), any(1))?, commit(any(0), any(2))?);
            let landed = Landed {
                base: &base,
                head: head.as_deref(),
            };
            generator::check_landing(&root, landed, &interrupts)
        }
        "tree" => generator::check_tree(&root),
        "copies" => {
            let base = base(any(0), any(2))?;
            generator::check_copy_sources(&root, stage(any(1))?, &base, text(any(3))?, &interrupts)
        }
        other => return Err(BadRequest(format!("no call {other}")).into()),
    })
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut answers = Vec::new();
    let requests = items(args.required(0, "requests")?)?;
    let interrupts = interrupts_of(requests)?;
    for request in requests {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        let first = args.first().unwrap_or(&Value::None);
        let answer = match text(name)? {
            "sh" => answered(shell(text(first)?))?,
            "constants" => ("ok", constants()),
            "run" => answered(run(first, &interrupts))?,
            name => match check(name, args) {
                Ok(done) => ended(done.map(|()| Value::None))?,
                Err(failure) => answered(Err(failure))?,
            },
        };
        answers.push(dict(vec![answer]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
