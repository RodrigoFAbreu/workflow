//! The parity shim's operations for `source`. `source_wrappers.py` is their Python side.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use workflow_core::pyfmt::os::path_text;
use workflow_core::pyfmt::py_repr_str;
use workflow_pyvalue::value::Value;

use crate::parity_ops::{Args, BadRequest, Op, Outcome};
use crate::release::{sha256, Release, ReleaseError};
use crate::source::{
    self, Chooser, Deadline, DiscoveryFailure, Listing, Origin, Pin, Pins, ReleaseCache,
    ReleaseSource, ReleaseUnavailableError, SnapshotRelease, SourceError, Transport,
};

type Request<T> = Result<T, BadRequest>;

pub(crate) const OPS: &[(&str, Op)] = &[
    ("source.constants", |_| Ok(Outcome::Value(constants()))),
    ("source.published_pins", |_| {
        let path = Path::new("published_releases.json");
        Ok(outcome(
            Pins::parse(source::PUBLISHED_RELEASES, path).and_then(|pins| described(&pins)),
        ))
    }),
    ("source.load_pins", |args| {
        let pins = load_pins(string(args.required(0, "path")?)?)?;
        Ok(outcome(pins.and_then(|pins| described(&pins))))
    }),
    ("source.pinned_only", |args| {
        let flag = *args.required(0, "flag")? == Value::Bool(true);
        let environ = args.required(1, "environ")?;
        let answer = source::pinned_only(flag, &|name| variable(environ, name));
        Ok(Outcome::Value(Value::Bool(answer)))
    }),
    ("source.is_strict_version", |args| {
        let Value::List(texts) = args.required(0, "texts")? else {
            return Err(BadRequest("texts must be a list".to_owned()));
        };
        let strict =
            |text: &Value| matches!(text, Value::Str(text) if source::is_strict_version(text));
        let answers = texts.iter().map(|text| Value::Bool(strict(text)));
        Ok(Outcome::Value(Value::List(answers.collect())))
    }),
    ("source.not_a_version", |args| {
        let origin = match string(args.required(1, "origin")?)? {
            "record" => Origin::Record,
            _ => Origin::Option,
        };
        let version = args.required(0, "version")?;
        Ok(failure(source::not_a_version(version, origin)))
    }),
    ("source.incompatible", |args| {
        let text = |index, name| string(args.required(index, name)?);
        let manager = optional(args.required(2, "manager")?)?;
        let error = source::incompatible(text(0, "version")?, text(1, "needs")?, manager);
        Ok(failure(SourceError::Incompatible(error)))
    }),
    ("source.log_once", |args| {
        let Value::List(messages) = args.required(0, "messages")? else {
            return Err(BadRequest("messages must be a list".to_owned()));
        };
        for message in messages {
            match message {
                Value::None => source::reset_logged_once(),
                message => {
                    if let Err(error) = source::log_once(string(message)?) {
                        return Ok(failure(error));
                    }
                }
            }
        }
        Ok(Outcome::Value(Value::None))
    }),
    ("source.select", |args| {
        let option = optional(args.required(0, "option")?)?;
        let environ = args.required(1, "environ")?;
        let web = Web::default();
        let selected = ReleaseSource::select(
            option.map(OsStr::new),
            &|name| variable(environ, name),
            &web,
        );
        Ok(outcome(selected.map(|source| {
            let directory = source.directory.as_deref().map(path_text);
            dict([
                ("value", text(source.value)),
                ("directory", maybe(directory)),
            ])
        })))
    }),
    ("source.location", |args| {
        let text = |index, name| string(args.required(index, name)?);
        let web = Web::default();
        let found = ReleaseSource::new(text(0, "value")?, &web);
        let (version, name) = (text(1, "version")?, text(2, "name")?);
        let location = found.and_then(|source| source.location(version, name));
        Ok(outcome(location.map(Value::Str)))
    }),
    ("source.check_urls", |args| {
        let Value::List(urls) = args.required(0, "urls")? else {
            return Err(BadRequest("urls must be a list".to_owned()));
        };
        let checked = urls.iter().map(|url| {
            let checked = source::check_url(string(url)?);
            Ok(encoded(outcome(checked.map(|()| Value::None))))
        });
        let checked: Request<_> = checked.collect();
        Ok(Outcome::Value(Value::List(checked?)))
    }),
    ("source.cache_root", |args| {
        let option = optional(args.required(0, "option")?)?.map(Path::new);
        let environ = args.required(1, "environ")?;
        let root = source::cache_root(option, &|name| variable(environ, name));
        Ok(outcome(
            root.map(|root| text(path_text(&root))).map_err(Into::into),
        ))
    }),
    ("source.parse_github_listing", |args| {
        let raw = string(args.required(0, "text")?)?;
        Ok(outcome(
            source::parse_github_listing(raw.as_bytes()).map(listed),
        ))
    }),
    ("source.derive_pin", |args| {
        let version = string(args.required(0, "version")?)?;
        let sums = string(args.required(1, "sums_text")?)?;
        Ok(outcome(source::derive_pin(version, sums).map(|p| pin(&p))))
    }),
    ("source.parse_sums_text", |args| {
        let sums = string(args.required(0, "text")?)?;
        let name = string(args.required(1, "name")?)?;
        let sums = source::parse_sums_text(sums, name);
        let sums = sums.map(|sums| sums.into_iter().map(|(k, v)| (k, text(v))).collect());
        Ok(outcome(sums.map(Value::Dict)))
    }),
    ("source.deadline", |args| {
        let deadline = Deadline::after(seconds(args.required(0, "seconds")?)?);
        let most = Duration::from_secs(source::DISCOVERY_TIMEOUT_SECONDS);
        Ok(outcome(
            deadline
                .timeout()
                .map(|timeout| Value::Bool(timeout == most)),
        ))
    }),
    ("source.run", |args| {
        let answers = match args.required(0, "defaults")?.get("web") {
            Some(Value::Dict(answers)) => answers.clone(),
            _ => Vec::new(),
        };
        let web = Web {
            answers,
            asked: RefCell::default(),
        };
        run(args, &web, &|| Value::List(web.asked.take()))
    }),
];

// -------------------------------------------------------------------- values

fn string(value: &Value) -> Request<&str> {
    match value {
        Value::Str(text) => Ok(text),
        _ => Err(BadRequest("an argument must be a string".to_owned())),
    }
}

fn optional(value: &Value) -> Request<Option<&str>> {
    match value {
        Value::None => Ok(None),
        value => string(value).map(Some),
    }
}

fn seconds(value: &Value) -> Request<Duration> {
    let whole = match value {
        Value::Int(digits) => digits.parse().ok(),
        _ => None,
    };
    let whole = whole.ok_or_else(|| BadRequest("not a number of seconds".to_owned()))?;
    Ok(Duration::from_secs(whole))
}

fn text(text: impl Into<String>) -> Value {
    Value::Str(text.into())
}

fn maybe(text: Option<impl Into<String>>) -> Value {
    text.map_or(Value::None, |text| Value::Str(text.into()))
}

fn texts(texts: Vec<String>) -> Value {
    Value::List(texts.into_iter().map(Value::Str).collect())
}

fn dict<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Dict(fields.map(|(name, value)| (name.to_owned(), value)).into())
}

fn variable(environ: &Value, name: &str) -> Option<OsString> {
    match environ.get(name) {
        Some(Value::Str(value)) => Some(value.into()),
        _ => None,
    }
}

fn outcome(result: Result<Value, SourceError>) -> Outcome {
    result.map_or_else(failure, Outcome::Value)
}

pub(crate) fn failure(error: SourceError) -> Outcome {
    let message = error.to_string();
    let (class, fields) = match error {
        SourceError::NotPublished(e) => {
            let origin = match e.origin {
                Origin::Option => "option",
                Origin::Record => "record",
            };
            let fields = vec![("kind", text(e.kind)), ("origin", text(origin))];
            ("ReleaseNotPublishedError", fields)
        }
        SourceError::Unavailable(e) => (
            "ReleaseUnavailableError",
            vec![
                ("kind", maybe(e.kind)),
                ("version", maybe(e.version)),
                ("source", maybe(e.source)),
            ],
        ),
        SourceError::Floor(e) => (
            "ReleaseFloorError",
            vec![
                ("kind", text(e.kind)),
                ("installed", text(e.installed)),
                ("version", maybe(e.version)),
                ("needs", maybe(e.needs)),
            ],
        ),
        SourceError::Incompatible(e) => (
            "ReleaseIncompatibleError",
            vec![
                ("version", text(e.version)),
                ("needs", text(e.needs)),
                ("manager", maybe(e.manager)),
            ],
        ),
        SourceError::Discovery(e) => (
            "DiscoveryFailure",
            vec![
                ("reason", text(e.reason)),
                ("expired", Value::Bool(e.expired)),
            ],
        ),
        SourceError::Release(ReleaseError::Integrity(e)) => (
            "ReleaseIntegrityError",
            vec![
                ("kind", maybe(e.kind)),
                ("version", e.version),
                ("newer_manager", Value::Bool(e.newer_manager)),
            ],
        ),
        SourceError::Release(ReleaseError::Python(e)) => {
            let class = e.class().to_owned();
            return Outcome::Exception { class, message };
        }
    };
    Outcome::Refusal {
        class: class.to_owned(),
        message,
        fields: fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    }
}

/// An outcome as a value of a bigger one: `{frame tag: payload}`.
pub(crate) fn encoded(outcome: Outcome) -> Value {
    match outcome {
        Outcome::Value(value @ Value::Str(_)) => dict([("str", value)]),
        Outcome::Value(value) => dict([("json", value)]),
        Outcome::Bytes(bytes) => dict([("bytes", text(sha256(&bytes)))]),
        Outcome::Refusal {
            class,
            message,
            fields,
        } => {
            let refusal = dict([
                ("class", text(class)),
                ("message", text(message)),
                ("fields", Value::Dict(fields)),
            ]);
            dict([("refusal", refusal)])
        }
        Outcome::Exception { class, message } => {
            dict([("exception", text(format!("{class}: {message}")))])
        }
    }
}

fn constants() -> Value {
    let int = |number: usize| Value::int(number as i64);
    dict([
        (
            "PINS_SCHEMA_VERSION",
            Value::int(source::PINS_SCHEMA_VERSION),
        ),
        ("SOURCE_ENV", text(source::SOURCE_ENV)),
        ("CACHE_ENV", text(source::CACHE_ENV)),
        ("DEFAULT_SOURCE", text(source::DEFAULT_SOURCE)),
        ("PINNED_ONLY_ENV", text(source::PINNED_ONLY_ENV)),
        ("GITHUB_LISTING_URL", text(source::GITHUB_LISTING_URL)),
        ("LISTING_PAGE_SIZE", int(source::LISTING_PAGE_SIZE)),
        (
            "FETCH_TIMEOUT_SECONDS",
            int(source::FETCH_TIMEOUT_SECONDS as usize),
        ),
        ("MAX_ASSET_BYTES", int(source::MAX_ASSET_BYTES)),
        ("MAX_REDIRECTS", int(source::MAX_REDIRECTS)),
        (
            "DISCOVERY_TIMEOUT_SECONDS",
            int(source::DISCOVERY_TIMEOUT_SECONDS as usize),
        ),
        (
            "DISCOVERY_DEADLINE_SECONDS",
            int(source::DISCOVERY_DEADLINE_SECONDS as usize),
        ),
        ("MAX_LISTING_BYTES", int(source::MAX_LISTING_BYTES)),
        ("MAX_SUMS_BYTES", int(source::MAX_SUMS_BYTES)),
        (
            "MAX_MANIFEST_ASSET_BYTES",
            int(source::MAX_MANIFEST_ASSET_BYTES),
        ),
        ("COMPLETE_NAME", text(source::COMPLETE_NAME)),
        ("TREE_NAME", text(source::TREE_NAME)),
        ("SOURCE_NAME", text(source::SOURCE_NAME)),
        ("TRUST_PINNED", text(source::TRUST_PINNED)),
        ("TRUST_DISCOVERED", text(source::TRUST_DISCOVERED)),
        (
            "AVAILABILITY_KINDS",
            Value::List(source::AVAILABILITY_KINDS.map(text).into()),
        ),
    ])
}

fn pin(pin: &Pin) -> Value {
    dict([
        ("version", text(&pin.version)),
        ("archive", text(&pin.archive)),
        ("sha256", text(&pin.sha256)),
        ("manifest_sha256", text(&pin.manifest_sha256)),
    ])
}

fn described(pins: &Pins) -> Result<Value, SourceError> {
    let releases = pins.releases.iter().map(|p| (p.version.clone(), pin(p)));
    Ok(dict([
        ("repository", text(&pins.repository)),
        ("releases", Value::Dict(releases.collect())),
        ("versions", texts(pins.versions()?)),
    ]))
}

fn listed(listing: Listing) -> Value {
    let rejected = listing.rejected.into_iter();
    dict([
        ("versions", texts(listing.versions)),
        ("complete", Value::Bool(listing.complete)),
        (
            "rejected",
            Value::Dict(
                rejected
                    .map(|(version, why)| (version, text(why)))
                    .collect(),
            ),
        ),
    ])
}

/// Only the shim reads a pin file.
pub(crate) fn load_pins(path: &str) -> Request<Result<Pins, SourceError>> {
    let content = std::fs::read_to_string(path).map_err(|e| BadRequest(e.to_string()))?;
    Ok(Pins::parse(&content, Path::new(path)))
}

// ---------------------------------------------------------------------- runs

/// The answers that a case gives for its URLs, and what was asked.
#[derive(Default)]
pub(crate) struct Web {
    pub(crate) answers: Vec<(String, Value)>,
    pub(crate) asked: RefCell<Vec<Value>>,
}

impl Transport for Web {
    fn read(
        &self,
        url: &str,
        cap: usize,
        _deadline: Option<&Deadline>,
        accept: Option<&str>,
    ) -> Result<Vec<u8>, SourceError> {
        self.asked.borrow_mut().push(Value::List(vec![
            text(url),
            Value::int(cap as i64),
            maybe(accept),
        ]));
        let answer = self.answers.iter().find(|(known, _)| known == url);
        let failure = match answer.map(|(_, answer)| answer) {
            Some(Value::Str(content)) => return Ok(content.clone().into_bytes()),
            Some(Value::Dict(failure)) => failure.first(),
            _ => None,
        };
        Err(match failure {
            Some((kind, Value::Str(reason))) if kind == "discovery" || kind == "expired" => {
                SourceError::Discovery(DiscoveryFailure {
                    reason: reason.clone(),
                    expired: kind == "expired",
                })
            }
            _ => SourceError::Unavailable(ReleaseUnavailableError {
                message: format!("cannot fetch {url}: no answer"),
                kind: Some("fetch-url"),
                version: None,
                source: Some(url.to_owned()),
            }),
        })
    }

    fn copy(&self, url: &str, _dest: &Path) -> Result<(), SourceError> {
        self.read(url, 0, None, None).map(|_| ())
    }
}

/// `sh -c command` with these arguments; returns its standard output.
fn shell(command: &str, arguments: &[&Path]) -> Request<String> {
    let done = Command::new("sh")
        .args(["-c", command, "sh"])
        .args(arguments)
        .output()
        .map_err(|e| BadRequest(e.to_string()))?;
    let failed = || BadRequest(format!("failed: {}", py_repr_str(command)));
    done.status.success().then_some(()).ok_or_else(failed)?;
    String::from_utf8(done.stdout).map_err(|e| BadRequest(e.to_string()))
}

/// `run(defaults, steps)`: calls in the working directory, one after the other. Each gives its
/// outcome and the lines that changed in what the shell command `listing` prints; a snapshot is
/// removed after that. The shell command `start` comes first, and `finally` empties the
/// directory. `asked` tells what the transport was asked since the last time.
pub(crate) fn run(
    args: &Args,
    transport: &dyn Transport,
    asked: &dyn Fn() -> Value,
) -> Request<Outcome> {
    let defaults = args.required(0, "defaults")?;
    let Value::List(steps) = args.required(1, "steps")? else {
        return Err(BadRequest("steps must be a list".to_owned()));
    };
    let command = |name| string(defaults.get(name).unwrap_or(&Value::None));
    let listing = command("listing")?;
    let lines = || -> Request<Vec<String>> {
        Ok(shell(listing, &[])?.lines().map(str::to_owned).collect())
    };
    let mut results = Vec::with_capacity(steps.len());
    shell(command("start")?, &[])?;
    let mut before = lines()?;
    for step in steps {
        let field = |name: &str| {
            let given = step.get(name).or_else(|| defaults.get(name));
            given.unwrap_or(&Value::None)
        };
        let (outcome, held) = call(&field, transport, asked)?;
        let after = lines()?;
        let (old, new): (HashSet<_>, HashSet<_>) =
            (before.iter().collect(), after.iter().collect());
        let gone = before.iter().filter(|line| !new.contains(line));
        let came = after.iter().filter(|line| !old.contains(line));
        let changed = gone
            .map(|line| text(format!("- {line}")))
            .chain(came.map(|line| text(format!("+ {line}"))));
        results.push(dict([
            ("outcome", encoded(outcome)),
            ("changed", Value::List(changed.collect())),
        ]));
        drop(held);
        before = after;
    }
    shell(command("finally")?, &[])?;
    Ok(Outcome::Value(Value::List(results)))
}

fn call<'v>(
    field: &dyn Fn(&str) -> &'v Value,
    transport: &dyn Transport,
    asked: &dyn Fn() -> Value,
) -> Request<(Outcome, Option<SnapshotRelease>)> {
    let given = |name| string(field(name));
    let name = given("call")?;
    if name == "sh" {
        let printed = shell(given("command")?, &[])?;
        return Ok((Outcome::Value(text(printed)), None));
    }
    let pins = match load_pins(given("pins")?)? {
        Ok(pins) => pins,
        Err(error) => return Ok((failure(error), None)),
    };
    let parent = optional(field("parent"))?.map(Path::new);
    let version = field("version");
    if name == "local_release" {
        let directory = Path::new(given("directory")?);
        let requested = Some(version).filter(|version| **version != Value::None);
        let release = source::local_release(directory, requested, &pins, parent);
        return Ok(snapshot(release));
    }
    let source = optional(field("source"))?.map(|value| ReleaseSource::new(value, transport));
    let source = match source.transpose() {
        Ok(source) => source,
        Err(error) => return Ok((failure(error), None)),
    };
    let (needs, admitting) = (optional(field("needs"))?, optional(field("at_admit"))?);
    let admit = |release: &Release| {
        if let Some(command) = admitting {
            shell(command, &[]).expect("the case's command works");
        }
        let Some(needs) = needs else { return Ok(()) };
        let version = release.version.py_repr()?;
        let error = source::incompatible(&version, needs, Some("1.23.2"));
        Err(SourceError::Incompatible(error))
    };
    let written = optional(field("after_copy"))?;
    let after_copy = |snapshot: &Path, entry: &Path| {
        if let Some(command) = written {
            shell(command, &[snapshot, entry]).expect("the case's command works");
        }
    };
    let mut cache = ReleaseCache::new(Path::new(given("root")?), source, &pins);
    cache.discover = *field("discover") == Value::Bool(true);
    cache.admit = Some(&admit);
    cache.after_snapshot_copy = Some(&after_copy);

    let from = || {
        let source = cache.source.as_ref();
        source.ok_or_else(|| BadRequest(format!("{name} needs a source")))
    };
    let deadline = match field("seconds") {
        Value::None => Deadline::default(),
        value => Deadline::after(seconds(value)?),
    };
    let result = match name {
        "resolve" => {
            let read_only = *field("read_only") == Value::Bool(true);
            return Ok(snapshot(cache.resolve(version, parent, read_only)));
        }
        "ensure" => cache.ensure(version).map(|entry| text(path_text(&entry))),
        "cached" => cache.cached(version).map(Value::Bool),
        "cached_manifest" => {
            let manifest = cache.cached_manifest(version);
            manifest.map(|manifest| maybe(manifest.map(|data| sha256(&data))))
        }
        "known_local" => cache.known_local().map(texts),
        "identity" => cache.identity().map(maybe),
        "choose" => {
            let local = match field("local") {
                Value::List(names) => names.iter().map(|n| string(n).map(str::to_owned)).collect(),
                _ => Ok(Vec::new()),
            };
            let mut chooser = Chooser::new(&cache, local?, optional(field("floor"))?);
            let most = match field("take") {
                Value::Int(digits) => digits.parse().unwrap_or(usize::MAX),
                _ => usize::MAX,
            };
            let offered: Result<Vec<_>, _> = chooser.by_ref().take(most).collect();
            offered.map(|offered| {
                let skipped = chooser.skipped.iter();
                let skipped = skipped.map(|(version, why)| (version.clone(), text(why)));
                dict([
                    ("offered", texts(offered)),
                    ("cut_by_floor", Value::Bool(chooser.cut_by_floor)),
                    ("offline", maybe(chooser.offline.clone())),
                    ("skipped", Value::Dict(skipped.collect())),
                ])
            })
        }
        "listing" => {
            let listing = from()?.listing(&pins.repository, &deadline);
            listing.map(|listing| listing.map_or(Value::None, listed))
        }
        "inspect" => from()?
            .inspect(given("version")?, Some(&deadline))
            .map(|c| {
                dict([
                    ("version", text(&c.version)),
                    ("pin", pin(&c.pin)),
                    ("manifest", text(sha256(&c.manifest))),
                ])
            }),
        "read" => {
            let cap = seconds(field("cap"))?.as_secs() as usize;
            let data = from()?.read(given("version")?, given("name")?, cap, Some(&deadline));
            data.map(|data| text(sha256(&data)))
        }
        "fetch" => {
            let dest = PathBuf::from(given("dest")?);
            let fetched = from()?.fetch(given("version")?, given("name")?, &dest);
            fetched.map(|()| Value::None)
        }
        "asked" => Ok(asked()),
        _ => return Err(BadRequest(format!("no such call: {name}"))),
    };
    Ok((outcome(result), None))
}

fn snapshot(release: Result<SnapshotRelease, SourceError>) -> (Outcome, Option<SnapshotRelease>) {
    let release = match release {
        Ok(release) => release,
        Err(error) => return (failure(error), None),
    };
    let parent = release.root.parent().unwrap_or(&release.root);
    let here = std::env::current_dir().unwrap_or_default();
    let shown = dict([
        (
            "parent",
            text(path_text(parent.strip_prefix(here).unwrap_or(parent))),
        ),
        ("version", release.version.clone()),
        ("source", release.source.clone()),
    ]);
    (Outcome::Value(shown), Some(release))
}
