//! The parity shim's operations for `advice` and `coverage`. `advice_wrappers.py` is their
//! Python side.

use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_pyvalue::value::Value;

use crate::advice::{self, Args as CommandLine, Context, Failure};
use crate::compatibility::{ContainmentError, DataFile, Finding, ReleaseMetadata, Severity};
use crate::coverage::gather_metadata;
use crate::install::{Drift, InstallError};
use crate::installation::{InstallationError, UnsupportedInstallationSchemaError};
use crate::parity_ops::{BadRequest, Op, Outcome};
use crate::parity_release::block;
use crate::parity_source::{encoded, failure, load_pins, Web};
use crate::release::{Release, ReleaseError, ReleaseIntegrityError, STATE_TEMPLATES};
use crate::source::{
    Deadline, DiscoveryFailure, Origin, ReleaseCache, ReleaseFloorError, ReleaseIncompatibleError,
    ReleaseNotPublishedError, ReleaseSource, ReleaseUnavailableError, SourceError,
};

type Checked<T> = Result<T, BadRequest>;

pub(crate) const OPS: &[(&str, Op)] = &[
    ("advice.run", |args| each(args.required(0, "calls")?, run)),
    ("coverage.gather", |args| {
        each(args.required(0, "calls")?, gather)
    }),
];

fn each(calls: &Value, function: fn(&Value) -> Checked<Value>) -> Checked<Outcome> {
    let results = items(calls)?.iter().map(function);
    Ok(Outcome::Value(Value::List(
        results.collect::<Checked<_>>()?,
    )))
}

fn bad(what: &str) -> BadRequest {
    BadRequest(format!("expected {what}"))
}

fn items(value: &Value) -> Checked<&[Value]> {
    match value {
        Value::List(items) => Ok(items),
        Value::None => Ok(&[]),
        _ => Err(bad("a list")),
    }
}

/// `value.get(key)`, `None` for a missing key.
fn of<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn some(value: &Value) -> Option<String> {
    match value {
        Value::Str(text) => Some(text.clone()),
        _ => None,
    }
}

fn string(value: &Value) -> Checked<String> {
    some(value).ok_or_else(|| bad("a string"))
}

fn strings(value: &Value) -> Checked<Vec<String>> {
    items(value)?.iter().map(string).collect()
}

fn flag(value: &Value) -> bool {
    *value == Value::Bool(true)
}

fn maybe(value: Option<String>) -> Value {
    value.map_or(Value::None, Value::Str)
}

fn pair(a: Value, b: Value) -> Value {
    Value::List(vec![a, b])
}

fn dict<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Dict(fields.map(|(name, value)| (name.to_owned(), value)).into())
}

/// A kind is `&'static str` in the port's errors; a case may name any.
fn leaked(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

// ------------------------------------------------------------------ advice

fn command_line(spec: &Value) -> CommandLine {
    let text = |key| some(of(spec, key));
    let path = |key| text(key).map(PathBuf::from);
    CommandLine {
        command: text("command"),
        target: path("target"),
        release_version: text("release_version"),
        release_source: text("release_source"),
        release_cache: text("release_cache"),
        release_dir: path("release_dir"),
        manager_root: path("manager_root"),
        profile: text("profile"),
        dry_run: flag(of(spec, "dry_run")),
    }
}

fn data_files(value: &Value) -> Checked<Vec<DataFile>> {
    let file = |spec: &Value| {
        let [path, state, backup] = items(spec)? else {
            return Err(bad("[path, state, backup]"));
        };
        Ok(DataFile {
            path: string(path)?,
            state: leaked(string(state)?),
            backup: some(backup),
        })
    };
    items(value)?.iter().map(file).collect()
}

fn context(spec: &Value) -> Checked<Context> {
    let finding = |spec: &Value| {
        Ok(Finding::new(
            Severity::Warning,
            &string(of(spec, "id"))?,
            string(of(spec, "title"))?,
            string(of(spec, "detail"))?,
        ))
    };
    let findings = items(of(spec, "data_findings"))?.iter().map(finding);
    let missing = strings(of(spec, "missing_templates"))?;
    Ok(Context {
        args: command_line(of(spec, "args")),
        installed_version: of(spec, "installed_version").clone(),
        installed_recorded: flag(of(spec, "installed_recorded")),
        cache_dir: some(of(spec, "cache_dir")),
        release_dir_version: of(spec, "release_dir_version").clone(),
        missing_templates: STATE_TEMPLATES
            .into_iter()
            .filter(|t| missing.iter().any(|m| m == t))
            .collect(),
        data_findings: findings.collect::<Checked<_>>()?,
        holds_data: flag(of(spec, "holds_data")),
        data_files: data_files(of(spec, "data_files"))?,
        installed_local: flag(of(spec, "installed_local")),
    })
}

/// An error that a case names by its Python class, with what picks its step.
enum Raised {
    Plain(Failure<'static>),
    Collision(Vec<Drift>),
    Installation(InstallationError),
    Source(SourceError),
    Containment(ContainmentError),
    Python(WorkflowError),
}

impl Raised {
    fn failure(&self) -> Failure<'_> {
        match self {
            Raised::Plain(failure) => *failure,
            Raised::Collision(collisions) => Failure::Collision(collisions),
            Raised::Installation(error) => Failure::Installation(error),
            Raised::Source(error) => Failure::Source(error),
            Raised::Containment(error) => Failure::Containment(error),
            Raised::Python(error) => Failure::Python(error),
        }
    }
}

/// What `advice` says to `error` for `command` on `target`: whether it reads the repository, and
/// the step.
pub(crate) fn advised(error: &InstallError, command: &str, target: &Path) -> Value {
    let context = Context {
        args: CommandLine {
            command: Some(command.to_owned()),
            target: Some(target.to_owned()),
            ..CommandLine::default()
        },
        ..Context::default()
    };
    let needs = advice::needs_data(error.into(), &context.args);
    pair(
        Value::Bool(needs),
        maybe(advice::next_step(error.into(), &context)),
    )
}

/// Collisions with these details.
pub(crate) fn collisions(details: &[String]) -> Vec<Drift> {
    let collision = |detail: &String| Drift::new("a", "occupied", detail.as_str());
    details.iter().map(collision).collect()
}

fn raised(spec: &Value) -> Checked<Raised> {
    let text = |key| some(of(spec, key));
    let kind = || text("kind").map(leaked);
    let message = "m".to_owned();
    let class = string(of(spec, "class"))?;
    Ok(match class.as_str() {
        "TargetNotFoundError" => Raised::Plain(Failure::TargetNotFound),
        "NotAGitRepositoryError" => Raised::Plain(Failure::NotAGitRepository),
        "AlreadyManagedError" => Raised::Plain(Failure::AlreadyManaged),
        "NotManagedError" => Raised::Plain(Failure::NotManaged),
        "UnknownProfileError" => Raised::Plain(Failure::UnknownProfile),
        "DriftError" => Raised::Plain(Failure::Drift),
        "CollisionError" => Raised::Collision(collisions(&strings(of(spec, "details"))?)),
        "CorruptInstallationError" => Raised::Installation(InstallationError::Corrupt(message)),
        "UnsupportedInstallationSchemaError" => {
            let value = of(spec, "value").clone();
            Raised::Installation(InstallationError::UnsupportedSchema(
                UnsupportedInstallationSchemaError { message, value },
            ))
        }
        "NotInstalledError" => Raised::Installation(InstallationError::NotInstalled(message)),
        "ReleaseNotPublishedError" => {
            Raised::Source(SourceError::NotPublished(ReleaseNotPublishedError {
                message,
                kind: kind().unwrap_or_default(),
                origin: match text("origin").as_deref() {
                    Some("record") => Origin::Record,
                    _ => Origin::Option,
                },
            }))
        }
        "ReleaseUnavailableError" => {
            Raised::Source(SourceError::Unavailable(ReleaseUnavailableError {
                message,
                kind: kind(),
                version: text("version"),
                source: text("source"),
            }))
        }
        "ReleaseFloorError" => Raised::Source(SourceError::Floor(ReleaseFloorError {
            message,
            kind: kind().unwrap_or_default(),
            installed: string(of(spec, "installed"))?,
            version: None,
            needs: text("needs"),
        })),
        "ReleaseIncompatibleError" => {
            Raised::Source(SourceError::Incompatible(ReleaseIncompatibleError {
                message,
                version: "1.0.0".to_owned(),
                needs: string(of(spec, "needs"))?,
                manager: None,
            }))
        }
        "ReleaseIntegrityError" => Raised::Source(SourceError::Release(ReleaseError::Integrity(
            ReleaseIntegrityError {
                message,
                kind: kind(),
                version: of(spec, "version").clone(),
                newer_manager: flag(of(spec, "newer_manager")),
            },
        ))),
        "DiscoveryFailure" => Raised::Source(SourceError::Discovery(DiscoveryFailure {
            reason: message,
            expired: false,
        })),
        "ContainmentError" => Raised::Containment(ContainmentError {
            message,
            kind: kind().unwrap_or_default(),
        }),
        "OSError" | "PermissionError" | "FileNotFoundError" | "ValueError" | "RuntimeError" => {
            Raised::Python(WorkflowError::builtin(leaked(class), message))
        }
        _ => return Err(bad("a known error class")),
    })
}

fn run(call: &Value) -> Checked<Value> {
    let given = || context(of(call, "context"));
    Ok(match string(of(call, "fn"))?.as_str() {
        "step" => {
            let (context, error) = (given()?, raised(of(call, "error"))?);
            let needs = advice::needs_data(error.failure(), &context.args);
            let step = advice::next_step(error.failure(), &context);
            pair(Value::Bool(needs), maybe(step))
        }
        "problem_step" => {
            let problems = strings(of(call, "problems"))?;
            maybe(advice::problem_step(&given()?, &problems))
        }
        "success_step" => Value::Str(advice::success_step(&given()?)),
        "doctor_step" => Value::Str(advice::doctor_step(&given()?)),
        "unmanaged_status_step" => Value::Str(advice::unmanaged_status_step(&given()?)),
        "options" => {
            let (options, note) = advice::options(&given()?, of(call, "version"));
            let option = |(a, b): (String, String)| pair(Value::Str(a), Value::Str(b));
            pair(
                Value::List(options.into_iter().map(option).collect()),
                maybe(note),
            )
        }
        "data_step" => {
            let repo = string(of(call, "repo"))?;
            Value::Str(advice::data_step(&repo, &data_files(of(call, "files"))?))
        }
        "global" => {
            let tokens = strings(of(call, "unrecognized"))?;
            let misplaced = advice::misplaced_global_options(&tokens);
            let command = some(of(call, "command"));
            let step = advice::global_option_step(&misplaced, command.as_deref());
            let names = misplaced.iter().map(|n| Value::Str((*n).to_owned()));
            pair(Value::List(names.collect()), Value::Str(step))
        }
        "command_step" => Value::Str(advice::command_step()),
        "page" => {
            let anchor = some(of(call, "anchor"));
            let name = string(of(call, "name"))?;
            Value::Str(advice::page(&name, anchor.as_deref()))
        }
        "coverage_step" => match advice::coverage_step(&string(of(call, "title"))?) {
            Ok(step) => Value::Str(step),
            Err(error) => dict([(
                "exception",
                Value::Str(format!("{}: {}", error.class(), error.message())),
            )]),
        },
        "not_a_directory" => {
            let collisions = collisions(&strings(of(call, "details"))?);
            Value::Bool(advice::not_a_directory_tail(&collisions))
        }
        _ => return Err(bad("a known fn")),
    })
}

// ------------------------------------------------------------------ coverage

fn gathered(metadata: ReleaseMetadata) -> Value {
    let texts = |all: Vec<String>| Value::List(all.into_iter().map(Value::Str).collect());
    let blocks = metadata.blocks.iter();
    let blocks = blocks.map(|(v, b)| (v.clone(), b.as_ref().map_or(Value::None, block)));
    let unreadable = metadata.unreadable.into_iter();
    let unreadable = unreadable.map(|(v, why)| (v, Value::Str(why)));
    dict([
        ("versions", texts(metadata.versions)),
        ("blocks", Value::Dict(blocks.collect())),
        ("unreadable", Value::Dict(unreadable.collect())),
        ("catalog_incomplete", maybe(metadata.catalog_incomplete)),
        ("listed", texts(metadata.listed)),
        ("listing", Value::Str(metadata.listing)),
    ])
}

/// `gather_metadata` in the working directory, and the URLs that it asked for.
fn gather(call: &Value) -> Checked<Value> {
    let web = Web {
        answers: match of(call, "web") {
            Value::Dict(answers) => answers.clone(),
            _ => Vec::new(),
        },
        ..Web::default()
    };
    let result = gathering(call, &web)?;
    let result = match result {
        Ok(metadata) => Outcome::Value(gathered(metadata)),
        Err(error) => failure(error),
    };
    Ok(pair(encoded(result), Value::List(web.asked.take())))
}

fn gathering(call: &Value, web: &Web) -> Checked<Result<ReleaseMetadata, SourceError>> {
    let pins = match load_pins(&string(of(call, "pins"))?)? {
        Ok(pins) => pins,
        Err(error) => return Ok(Err(error)),
    };
    let target = match Release::new(Path::new(&string(of(call, "target"))?)) {
        Ok(target) => target,
        Err(error) => return Ok(Err(error.into())),
    };
    let source = some(of(call, "source")).map(|value| ReleaseSource::new(&value, web));
    let source = match source.transpose() {
        Ok(source) => source,
        Err(error) => return Ok(Err(error)),
    };
    let mut cache = ReleaseCache::new(Path::new(&string(of(call, "cache"))?), source, &pins);
    cache.discover = flag(of(call, "discover"));
    let deadline = match of(call, "seconds") {
        Value::Int(digits) => {
            let seconds = digits.parse().map_err(|_| bad("seconds"))?;
            Some(Deadline::after(Duration::from_secs(seconds)))
        }
        _ => None,
    };
    let installed = some(of(call, "installed"));
    Ok(gather_metadata(
        &cache,
        installed.as_deref(),
        &target,
        deadline.as_ref(),
    ))
}
