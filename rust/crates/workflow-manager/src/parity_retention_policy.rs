//! The parity shim's operations for `retention_policy`, and `shown` of `retention`.

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::path_text;
use workflow_pyvalue::value::Value;

use crate::parity_ops::{Args, BadRequest, Op, Outcome};
use crate::retention;
use crate::retention_policy::{self as policy, ApplyError, PolicyState, Refusal, State};

pub(crate) const OPS: &[(&str, Op)] = &[
    ("retention.shown", |args| {
        Ok(string(&retention::shown(args.required(0, "value")?)))
    }),
    ("retention_policy.constants", |_| {
        Ok(Outcome::Value(constants()))
    }),
    ("retention_policy.policy_errors", |args| {
        Ok(strings(policy::policy_errors(args.required(0, "policy")?)))
    }),
    ("retention_policy.check_record", |args| {
        Ok(strings(policy::check_record(args.required(0, "record")?)))
    }),
    ("retention_policy.describe", |args| {
        Ok(string(&policy::describe(args.required(0, "policy")?)))
    }),
    ("retention_policy.describe_unattended", |args| {
        let unattended = args.required(0, "unattended")?;
        Ok(string(&policy::describe_unattended(unattended)))
    }),
    ("retention_policy.enforcement_lines", |args| {
        let unattended = args.required(0, "unattended")?;
        Ok(strings(policy::enforcement_lines(unattended)))
    }),
    ("retention_policy.unattended_lines", |args| {
        let (state, target) = (state(args, 0)?, path(args, 1)?);
        let adopting = matches!(args.optional(2, "adopting"), Some(Value::Bool(true)));
        Ok(strings(policy::unattended_lines(&state, target, adopting)))
    }),
    ("retention_policy.block", |args| {
        Ok(strings(policy::block(&state(args, 0)?, path(args, 1)?)))
    }),
    ("retention_policy.step_for", |args| {
        let step = policy::step_for(named_state(text(args, 0, "state")?)?, path(args, 1)?);
        Ok(step.map_or_else(exception, |step| string(&step)))
    }),
    ("retention_policy.adopt_command", |args| {
        Ok(string(&policy::adopt_command(path(args, 0)?)))
    }),
    ("retention_policy.paths", |args| {
        let target = path(args, 0)?;
        let paths = [
            policy::directory(target),
            policy::policy_path(target),
            policy::record_path(target),
        ];
        Ok(strings(paths.iter().map(|p| path_text(p)).collect()))
    }),
    ("retention_policy.canonical", |args| {
        let bytes = policy::canonical(args.required(0, "policy")?);
        Ok(bytes.map_or_else(exception, Outcome::Bytes))
    }),
    ("retention_policy.digest_of", |args| {
        let digest = policy::digest_of(args.required(0, "policy")?);
        Ok(digest.map_or_else(exception, |digest| string(&digest)))
    }),
    ("retention_policy.serialize_record", |args| {
        let bytes = policy::serialize_record(args.required(0, "record")?);
        Ok(bytes.map_or_else(exception, Outcome::Bytes))
    }),
    ("retention_policy.sentences", |args| {
        let digest = text(args, 0, "digest")?;
        let sentences = [
            policy::sentence(digest),
            policy::unattended_sentence(digest),
        ];
        Ok(strings(sentences.into()))
    }),
    ("retention_policy.holds", |args| {
        let (given, digest) = (args.required(0, "text")?, text(args, 1, "digest")?);
        Ok(Outcome::Value(Value::List(vec![
            Value::Bool(policy::confirmation_holds(given, digest)),
            Value::Bool(policy::unattended_confirmation_holds(given, digest)),
        ])))
    }),
    ("retention_policy.is_timestamp", |args| {
        let stamp = policy::is_timestamp(args.required(0, "value")?);
        Ok(Outcome::Value(Value::Bool(stamp)))
    }),
    ("retention_policy.load", |args| {
        Ok(Outcome::Value(fields(&policy::load(path(args, 0)?))))
    }),
    ("retention_policy.usable_policy", |args| {
        let state = policy::usable_policy(path(args, 0)?);
        Ok(state.map_or_else(refusal, |state| Outcome::Value(fields(&state))))
    }),
    ("retention_policy.adopt", |args| {
        let target = path(args, 0)?;
        Ok(match policy::usable_policy(target) {
            Ok(state) => applied(target, &state, text(args, 1, "confirmation")?),
            Err(refused) => refusal(refused),
        })
    }),
    ("retention_policy.adopted_mode", |args| {
        let (target, given) = (path(args, 0)?, text(args, 1, "confirmation")?);
        let state = policy::usable_policy(target).map_err(|r| BadRequest(r.cause))?;
        policy::apply(target, &state, OsStr::new(given))
            .map_err(|e| BadRequest(format!("{e:?}")))?;
        let found = policy::record_path(target).metadata();
        let found = found.map_err(|e| BadRequest(e.to_string()))?;
        let mode = found.permissions().mode() & 0o7777;
        Ok(Outcome::Value(Value::int(i64::from(mode))))
    }),
    ("retention_policy.apply", |args| {
        let (target, state) = (path(args, 0)?, state(args, 1)?);
        Ok(applied(target, &state, text(args, 2, "confirmation")?))
    }),
];

fn applied(target: &Path, state: &PolicyState, confirmation: &str) -> Outcome {
    match policy::apply(target, state, OsStr::new(confirmation)) {
        Ok(record) => Outcome::Value(record),
        Err(ApplyError::Refusal(refused)) => refusal(refused),
        Err(ApplyError::Python(error)) => exception(error),
    }
}

fn constants() -> Value {
    let list = |items: &[&str]| Value::List(items.iter().map(|item| str(item)).collect());
    let int = |n: usize| Value::Int(n.to_string());
    let thresholds = policy::THRESHOLDS.map(|(key, high, label)| {
        let entry = Value::List(vec![Value::int(high), str(label)]);
        (key.to_owned(), entry)
    });
    let integers = policy::UNATTENDED_INTEGERS.map(|(key, low, high)| {
        let entry = Value::List(vec![Value::int(low), Value::int(high)]);
        (key.to_owned(), entry)
    });
    let words = State::ALL.into_iter().filter_map(|state| {
        let words = state.words()?;
        Some((state.to_string(), str(words)))
    });
    dict([
        ("PROGRAM", str(retention::PROGRAM)),
        ("DIRECTORY", str(policy::DIRECTORY)),
        ("POLICY_FILE", str(policy::POLICY_FILE)),
        ("RECORD_FILE", str(policy::RECORD_FILE)),
        ("POLICY_LIMIT", int(policy::POLICY_LIMIT)),
        ("RECORD_LIMIT", int(policy::RECORD_LIMIT)),
        ("SCHEMA_VERSION", Value::int(policy::SCHEMA_VERSION)),
        ("MODES", list(&policy::MODES)),
        ("THRESHOLDS", Value::Dict(thresholds.into())),
        ("UNATTENDED_BOOLEANS", list(&policy::UNATTENDED_BOOLEANS)),
        ("UNATTENDED_INTEGERS", Value::Dict(integers.into())),
        ("PROBLEM_LIMIT", int(policy::PROBLEM_LIMIT)),
        ("DIGEST_SHOWN", int(policy::DIGEST_SHOWN)),
        ("ARCHIVE_ROOT", str(policy::ARCHIVE_ROOT)),
        ("WORDS", Value::Dict(words.collect())),
    ])
}

fn text<'a>(args: &'a Args, index: usize, name: &str) -> Result<&'a str, BadRequest> {
    match args.required(index, name)? {
        Value::Str(text) => Ok(text),
        _ => Err(BadRequest(format!("{name} must be a string"))),
    }
}

fn path(args: &Args, index: usize) -> Result<&Path, BadRequest> {
    text(args, index, "target").map(Path::new)
}

fn named_state(name: &str) -> Result<State, BadRequest> {
    let found = State::ALL.into_iter().find(|state| state.as_str() == name);
    found.ok_or_else(|| BadRequest(format!("no such state {name:?}")))
}

fn state(args: &Args, index: usize) -> Result<PolicyState, BadRequest> {
    state_of(args.required(index, "fields")?)
}

/// `PolicyState(**given)`
pub(crate) fn state_of(given: &Value) -> Result<PolicyState, BadRequest> {
    let string = |key: &str| match given.get(key) {
        Some(Value::Str(text)) => Some(text.clone()),
        _ => None,
    };
    let mut state = PolicyState::new(named_state(&string("state").unwrap_or_default())?);
    if let Some(mode) = string("mode") {
        state.mode = mode;
    }
    if let Some(Value::List(problems)) = given.get("problems") {
        let text = |problem: &Value| match problem {
            Value::Str(text) => Ok(text.clone()),
            _ => Err(BadRequest("a problem must be a string".to_owned())),
        };
        state.problems = problems.iter().map(text).collect::<Result<_, _>>()?;
    }
    state.policy = given.get("policy").cloned();
    state.digest = string("digest");
    state.adopted_at = string("adopted_at");
    state.unattended = given
        .get("unattended")
        .cloned()
        .filter(|u| *u != Value::None);
    Ok(state)
}

fn fields(state: &PolicyState) -> Value {
    let optional = |text: &Option<String>| text.as_deref().map_or(Value::None, str);
    let problems = state.problems.iter().map(|problem| str(problem));
    dict([
        ("state", str(state.state.as_str())),
        ("mode", str(&state.mode)),
        ("problems", Value::List(problems.collect())),
        ("policy", state.policy.clone().unwrap_or(Value::None)),
        ("digest", optional(&state.digest)),
        ("adopted_at", optional(&state.adopted_at)),
        (
            "unattended",
            state.unattended.clone().unwrap_or(Value::None),
        ),
    ])
}

fn str(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    let owned = items
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value));
    Value::Dict(owned.collect())
}

fn string(text: &str) -> Outcome {
    Outcome::Value(str(text))
}

fn strings(items: Vec<String>) -> Outcome {
    Outcome::Value(Value::List(items.into_iter().map(Value::Str).collect()))
}

fn exception(error: WorkflowError) -> Outcome {
    Outcome::Exception {
        class: error.class().to_owned(),
        message: error.message().to_owned(),
    }
}

fn refusal(refused: Refusal) -> Outcome {
    Outcome::Refusal {
        class: "Refusal".to_owned(),
        message: refused.cause.clone(),
        fields: vec![
            ("cause".to_owned(), Value::Str(refused.cause)),
            ("step".to_owned(), Value::Str(refused.step)),
        ],
    }
}
