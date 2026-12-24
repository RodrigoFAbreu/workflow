//! Operations of `release_txn`: one, `release_txn.call`, whose first argument names the function.
//! `rust/parity/components/controller/adapters/release_wrappers.py` is its Python side.

use std::path::Path;
use std::process::Command;

use workflow_core::git::Timeout;

use super::{forge, text, Args, BadRequest, Op, Outcome};
use crate::forge::GhForge;
use crate::gitrepo::GitRepoError;
use crate::pynum::float_repr;
use crate::release_notes::Resolution;
use crate::release_txn::{
    self as txn, Classification, ClassifyOptions, PublishOutcome, ReleaseContext, ReleaseError,
};
use crate::repo_policy::{self, Table};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("release_txn.call", call)];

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

fn paths<P: AsRef<Path>>(values: impl IntoIterator<Item = P>) -> Value {
    strings(values.into_iter().map(|path| shown_path(path.as_ref())))
}

fn shown_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Dict(items.map(|(key, value)| (key.to_owned(), value)).into())
}

fn classification(found: Classification) -> Value {
    let (succeeded, publishes) = (found.succeeded(), found.publishes());
    let outputs = dict(found.outputs().map(|(key, value)| (key, string(value))));
    let range = found.release_range;
    dict([
        ("state", string(found.state)),
        ("version", string(found.version)),
        ("tag", string(found.tag)),
        ("commit", string(found.commit)),
        ("target", string(found.target)),
        ("tag_commit", optional(found.tag_commit)),
        ("release", found.release.map_or(Value::None, forge::release)),
        ("detail", string(found.detail)),
        ("unsettled", strings(found.unsettled)),
        ("problems", strings(found.problems)),
        (
            "release_range",
            range.map_or(Value::None, |(base, commit)| {
                Value::List(vec![optional(base), string(commit)])
            }),
        ),
        ("succeeded", Value::Bool(succeeded)),
        ("publishes", Value::Bool(publishes)),
        ("outputs", outputs),
    ])
}

fn published(done: PublishOutcome) -> Value {
    dict([
        ("state", string(done.state)),
        ("tag", string(done.tag)),
        ("target", string(done.target)),
        ("action", string(done.action)),
        ("tagged", Value::Bool(done.tagged)),
        ("uploaded", strings(done.uploaded)),
        ("url", string(done.url)),
        ("notes", string(done.notes)),
    ])
}

fn resolution(found: Resolution) -> Value {
    let summary = found.summary();
    let used = found.used.into_iter().map(|used| {
        let block = dict([
            ("work_item_id", string(used.block.work_item_id)),
            ("digest", optional(used.block.digest)),
            ("notes", optional(used.block.notes)),
            ("problem", optional(used.block.problem)),
        ]);
        dict([("commit", string(used.commit)), ("block", block)])
    });
    let used = Value::List(used.collect());
    let superseded = found.superseded.into_iter();
    let superseded = superseded.map(|(commit, item)| strings([commit, item]));
    dict([
        ("text", string(found.text)),
        ("used", used),
        ("superseded", Value::List(superseded.collect())),
        ("summary", string(summary)),
    ])
}

fn answer<T>(result: Result<T, ReleaseError>, shown: impl FnOnce(T) -> Value) -> Outcome {
    result.map_or_else(Outcome::from, |found| Outcome::Value(shown(found)))
}

fn list(value: &Value) -> Result<Vec<String>, BadRequest> {
    match value {
        Value::List(items) => items
            .iter()
            .map(|item| Ok(text(item)?.to_owned()))
            .collect(),
        other => Err(BadRequest(format!("expected a list, not {other:?}"))),
    }
}

fn table(value: &Value) -> Result<Table, BadRequest> {
    match value {
        Value::Dict(items) => items
            .iter()
            .map(|(key, value)| Ok((key.clone(), text(value)?.to_owned())))
            .collect(),
        other => Err(BadRequest(format!("expected an object, not {other:?}"))),
    }
}

fn shown_table(table: Table) -> Value {
    let items = table.into_iter().map(|(key, value)| (key, string(value)));
    Value::Dict(items.collect())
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

/// The value of a keyword argument, `None` when it is absent or null.
fn option<'a>(args: &'a Args, name: &str) -> Option<&'a Value> {
    args.optional(usize::MAX, name)
        .filter(|value| !matches!(value, Value::None))
}

fn flag(args: &Args, name: &str, default: bool) -> Result<bool, BadRequest> {
    match option(args, name) {
        None => Ok(default),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(other) => Err(BadRequest(format!("{name} is no flag: {other:?}"))),
    }
}

fn timeout(args: &Args) -> Result<Option<Timeout>, BadRequest> {
    let bad = || BadRequest("timeout must be a number".to_owned());
    Ok(match option(args, "timeout") {
        None => None,
        Some(Value::Float(seconds)) => Some(Timeout::Float(*seconds)),
        Some(Value::Int(digits)) => Some(Timeout::Int(digits.parse().map_err(|_| bad())?)),
        Some(_) => return Err(bad()),
    })
}

/// A sleep that the scene records.
fn sleep(seconds: f64) {
    let done = Command::new("sleep").arg(float_repr(seconds)).status();
    assert!(done.is_ok_and(|status| status.success()), "no sleep");
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    txn::set_process_command_timeout_seconds(timeout(args)?);
    if let Some(outcome) = rootless(name, args)? {
        return Ok(outcome);
    }
    let root = Path::new(text(args.required(1, "root")?)?);
    let policy = match repo_policy::read_committed_policy(root, text(args.required(2, "rev")?)?) {
        Ok(Some(policy)) => policy,
        Ok(None) => return Err(BadRequest("no policy at the revision".to_owned())),
        Err(error) => return Ok(error.into()),
    };
    let mut ctx = ReleaseContext::new(root, policy, Box::new(GhForge::new("owner/name", None)));
    ctx.sleep = Box::new(sleep);
    let ctx = &ctx;

    let any = |index: usize| args.required(index + 3, "argument");
    let arg = |index: usize| text(any(index)?);
    let maybe = |value: &'_ Value| match value {
        Value::None => Ok(None),
        value => Ok(Some(text(value)?.to_owned())),
    };
    let folder = |name: &str| option(args, name).map(text).transpose();
    Ok(match name {
        "artifact_paths" => answer(txn::artifact_paths(ctx, arg(0)?), strings),
        "asset_names" => answer(txn::asset_names(ctx, arg(0)?), strings),
        "asset_set_problems" => answer(
            txn::asset_set_problems(ctx, Path::new(arg(0)?), &list(any(1)?)?, arg(2)?, arg(3)?),
            strings,
        ),
        "classify" => {
            let options = ClassifyOptions {
                fetch_tags: flag(args, "fetch_tags", true)?,
                verify_assets: flag(args, "verify_assets", true)?,
                tag_retry: flag(args, "tag_retry", false)?,
            };
            answer(txn::classify(ctx, arg(0)?, options), classification)
        }
        "covering_tag" => answer(txn::covering_tag(ctx, arg(0)?), |found| {
            found.map_or(Value::None, |tag| {
                strings([tag.name, tag.version, tag.commit])
            })
        }),
        "build_version" => match txn::build_version(ctx, arg(0)?, maybe(any(1)?)?.as_deref()) {
            Ok(version) => Outcome::Value(string(version)),
            Err(error) => error.into(),
        },
        "build" => answer(txn::build(ctx, arg(0)?, maybe(any(1)?)?.as_deref()), paths),
        "verify" => {
            let version = maybe(any(1)?)?;
            let root = folder("root")?.map(Path::new);
            answer(txn::verify(ctx, arg(0)?, version.as_deref(), root), paths)
        }
        "verify_published" => answer(
            txn::verify_published(ctx, arg(0)?, arg(1)?, arg(2)?),
            forge::release,
        ),
        "range_notes" => {
            let Value::List(range) = any(0)? else {
                return Err(BadRequest("a range is a pair".to_owned()));
            };
            let [base, commit] = &range[..] else {
                return Err(BadRequest("a range is a pair".to_owned()));
            };
            let range = (maybe(base)?, text(commit)?.to_owned());
            answer(txn::range_notes(ctx, &range, arg(1)?), resolution)
        }
        "render_notes" => answer(txn::render_notes(ctx, arg(0)?, arg(1)?, arg(2)?), string),
        "resumed_tag_notes" => {
            let remote = flag(args, "remote", false)?;
            let found = txn::resumed_tag_notes(ctx, arg(0)?, arg(1)?, arg(2)?, remote);
            answer(found, |(message, found)| {
                Value::List(vec![string(message), resolution(found)])
            })
        }
        "publish" => {
            let tagger = option(args, "tagger").map(list).transpose()?;
            let tagger = match tagger.as_deref() {
                None => None,
                Some([name, email]) => Some((name.as_str(), email.as_str())),
                Some(_) => return Err(BadRequest("a tagger is a pair".to_owned())),
            };
            let root = folder("artifacts_root")?.map(Path::new);
            answer(txn::publish(ctx, arg(0)?, arg(1)?, root, tagger), published)
        }
        _ => return Err(BadRequest(format!("no function {name}"))),
    })
}

/// The functions that need no context.
fn rootless(name: &str, args: &Args) -> Result<Option<Outcome>, BadRequest> {
    let any = |index: usize| args.required(index + 1, "argument");
    let arg = |index: usize| text(any(index)?);
    let raised = |error| Outcome::from(GitRepoError::from(error));
    Ok(Some(match name {
        "constants" => Outcome::Value(constants()),
        "parse_checksums" => match txn::parse_checksums(&raw(any(0)?)?) {
            Ok(listed) => Outcome::Value(shown_table(listed)),
            Err(error) => raised(error),
        },
        "render_checksums" => Outcome::Bytes(txn::render_checksums(&table(any(0)?)?)),
        "write_checksums" => {
            let digests = table(any(1)?)?;
            let written = txn::write_checksums(Path::new(arg(0)?), &digests, arg(2)?);
            answer(written, |path| string(shown_path(&path)))
        }
        "sha256_file" => match txn::sha256_file(Path::new(arg(0)?)) {
            Ok(digest) => Outcome::Value(string(digest)),
            Err(error) => raised(error),
        },
        "run_command" => {
            let (argv, env) = (list(any(0)?)?, table(any(1)?)?);
            match txn::run_command(&argv, &env, Path::new(arg(2)?)) {
                Ok(done) => Outcome::Value(Value::List(vec![
                    Value::Int(done.status.to_string()),
                    string(String::from_utf8_lossy(&done.stdout)),
                    string(String::from_utf8_lossy(&done.stderr)),
                ])),
                Err(error) => GitRepoError::Raised(workflow_core::wferr::Error::Git(error)).into(),
            }
        }
        _ => return Ok(None),
    }))
}

fn constants() -> Value {
    let delays = txn::TAG_VISIBILITY_DELAYS.iter();
    let timeout = match txn::command_timeout_seconds() {
        Timeout::Int(seconds) => seconds.to_string(),
        Timeout::Float(seconds) => float_repr(seconds),
    };
    dict([
        ("STATES", strings(txn::STATES)),
        ("SUCCESS_STATES", strings(txn::SUCCESS_STATES)),
        ("PUBLISHING_STATES", strings(txn::PUBLISHING_STATES)),
        ("TAGS_REFSPEC", string(txn::TAGS_REFSPEC)),
        (
            "TAG_VISIBILITY_DELAYS",
            Value::List(delays.map(|delay| Value::Float(*delay)).collect()),
        ),
        ("command_timeout_seconds", string(timeout)),
    ])
}
