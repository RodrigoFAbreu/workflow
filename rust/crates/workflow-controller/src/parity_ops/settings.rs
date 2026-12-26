//! `controller.settings` and `controller.review_mode`: both ops run a list of calls.
//! `rust/parity/components/controller/adapters/settings_wrappers.py` is the Python side.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use super::{text, Args, BadRequest, Op, Outcome};
use crate::protocol::Check;
use crate::review_mode::{self as review, Choice, Signal, Stage};
use crate::routing::{self, RoutingConfig, RoutingOptions};
use crate::runtime::{self, Raised};
use crate::settings::{self, EffectiveSettings, SettingsFile};
use crate::value::Value;
use workflow_core::pyfmt::os::path_text;

pub(super) const OPS: &[(&str, Op)] = &[("settings.calls", calls)];

/// Why a call gave no value.
enum Failure {
    Case(BadRequest),
    Raised(Raised),
}

impl From<BadRequest> for Failure {
    fn from(error: BadRequest) -> Self {
        Failure::Case(error)
    }
}

impl From<Raised> for Failure {
    fn from(error: Raised) -> Self {
        Failure::Raised(error)
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        Failure::Case(BadRequest(format!("the scene: {error}")))
    }
}

type Answer = Result<Value, Failure>;

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional<S: AsRef<str>>(value: Option<S>) -> Value {
    value.map_or(Value::None, |v| string(v.as_ref()))
}

fn strings<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Value {
    Value::List(values.into_iter().map(|v| string(v.as_ref())).collect())
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Dict(items.map(|(key, value)| (key.to_owned(), value)).into())
}

fn items(value: &Value) -> Result<&[(String, Value)], BadRequest> {
    match value {
        Value::Dict(items) => Ok(items),
        other => Err(BadRequest(format!("expected an object, not {other:?}"))),
    }
}

fn list(value: &Value) -> Result<&[Value], BadRequest> {
    match value {
        Value::List(items) => Ok(items),
        other => Err(BadRequest(format!("expected a list, not {other:?}"))),
    }
}

fn maybe(value: &Value) -> Result<Option<&str>, BadRequest> {
    match value {
        Value::None => Ok(None),
        other => text(other).map(Some),
    }
}

fn arg(args: &[Value], index: usize) -> Result<&Value, BadRequest> {
    args.get(index)
        .ok_or_else(|| BadRequest(format!("missing argument {index}")))
}

fn word(args: &[Value], index: usize) -> Result<&str, BadRequest> {
    text(arg(args, index)?)
}

fn config(config: Option<&RoutingConfig>) -> Value {
    config.map_or(Value::None, RoutingConfig::to_value)
}

fn file(loaded: &SettingsFile) -> Value {
    dict([
        ("path", string(path_text(&loaded.path))),
        ("exists", Value::Bool(loaded.exists)),
        ("sha256", optional(loaded.sha256.as_ref())),
        ("values", Value::Dict(loaded.values.clone())),
        ("routing_config", config(loaded.routing_config.as_ref())),
        ("unknown", strings(&loaded.unknown)),
        (
            "table_generation",
            loaded
                .table_generation
                .clone()
                .map_or(Value::None, Value::Int),
        ),
    ])
}

fn effective(effective: &EffectiveSettings) -> Value {
    let sources = effective
        .sources
        .iter()
        .map(|(key, source)| (key.clone(), string(*source)))
        .collect();
    dict([
        ("path", string(path_text(&effective.path))),
        ("sha256", optional(effective.sha256.as_ref())),
        ("values", Value::Dict(effective.values.clone())),
        ("sources", Value::Dict(sources)),
        ("routing_config", config(effective.routing_config.as_ref())),
    ])
}

fn resolved(args: &[Value]) -> Result<EffectiveSettings, Failure> {
    let loaded = settings::load(Path::new(word(args, 0)?))?;
    let cli = items(arg(args, 1)?)?;
    let routing = match args.get(2).map(maybe).transpose()?.flatten() {
        Some(source) => Some(
            routing::parse_routing_config(source, "cli.json")
                .map_err(|e| Failure::Raised(e.into()))?,
        ),
        None => None,
    };
    Ok(settings::resolve(&loaded, cli, routing.as_ref()))
}

fn table() -> Value {
    let rows = settings::TABLE
        .iter()
        .map(|row| {
            Value::List(vec![
                string(row.key),
                string(row.kind),
                settings::default_value(row),
                row.minimum.map_or(Value::None, Value::int),
                row.maximum.map_or(Value::None, Value::int),
                optional(row.cli_flag),
                Value::int(row.generation),
                strings(row.choices),
            ])
        })
        .collect();
    dict([
        ("rows", Value::List(rows)),
        ("table_generation", Value::int(settings::TABLE_GENERATION)),
        ("schema_version", Value::int(settings::SCHEMA_VERSION)),
        ("env", string(settings::ENV_SETTINGS)),
        ("relative_path", string(settings::RELATIVE_PATH)),
        ("review_modes", strings(settings::REVIEW_MODES)),
        ("process_defaults", strings(settings::PROCESS_DEFAULTS)),
    ])
}

fn walk(directory: &Path, seen: &mut Seen, out: &mut Vec<(String, Value)>) -> Result<(), Failure> {
    let mut names: Vec<PathBuf> = fs::read_dir(directory)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    names.sort();
    for path in names {
        let meta = fs::symlink_metadata(&path)?;
        let name = path_text(path.strip_prefix(".").unwrap_or(&path));
        let mode = meta.permissions().mode();
        if meta.is_symlink() {
            let target = path_text(&fs::read_link(&path)?);
            out.push((name, dict([("link", string(target))])));
            continue;
        }
        if meta.is_dir() {
            out.push((
                name,
                dict([("dir", string(format!("{:o}", mode & 0o7755)))]),
            ));
            walk(&path, seen, out)?;
            continue;
        }
        let identity = (meta.ino(), meta.mtime(), meta.mtime_nsec());
        let kept = seen.files.insert(name.clone(), identity) == Some(identity);
        let bytes = fs::read(&path).map(|b| String::from_utf8_lossy(&b).into_owned());
        out.push((
            name,
            dict([
                ("mode", string(format!("{:o}", mode & 0o7777))),
                ("kept", Value::Bool(kept)),
                ("content", optional(bytes.ok())),
            ]),
        ));
    }
    Ok(())
}

#[derive(Default)]
struct Seen {
    files: BTreeMap<String, (u64, i64, i64)>,
    writes: u64,
}

fn mode(value: &Value) -> Result<fs::Permissions, BadRequest> {
    u32::from_str_radix(text(value)?, 8)
        .map(fs::Permissions::from_mode)
        .map_err(|e| BadRequest(format!("mode: {e}")))
}

fn scene(name: &str, args: &[Value], seen: &mut Seen) -> Answer {
    if name == "snapshot" {
        let mut out = Vec::new();
        walk(Path::new("."), seen, &mut out)?;
        out.retain(|(name, _)| name != "calls.json");
        return Ok(Value::Dict(out));
    }
    let path = Path::new(word(args, 0)?);
    match name {
        "write" => {
            let content = match arg(args, 1)? {
                Value::Str(content) => content.clone().into_bytes(),
                other => hex(text(other.get("hex").unwrap_or(&Value::None))?)?,
            };
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, content)?;
            // A time of its own for each write, as the Python side gives it.
            seen.writes += 1;
            let at = UNIX_EPOCH + Duration::from_secs(seen.writes);
            fs::File::options()
                .write(true)
                .open(path)?
                .set_modified(at)?;
            if let Some(wanted) = args.get(2) {
                fs::set_permissions(path, mode(wanted)?)?;
            }
        }
        "mkdir" => fs::create_dir_all(path)?,
        "chmod" => fs::set_permissions(path, mode(arg(args, 1)?)?)?,
        "symlink" => symlink(word(args, 1)?, path)?,
        "remove" => fs::remove_file(path)?,
        _ => return Err(BadRequest(format!("unknown call {name:?}")).into()),
    }
    Ok(Value::None)
}

fn hex(digits: &str) -> Result<Vec<u8>, BadRequest> {
    (0..digits.len())
        .step_by(2)
        .map(|at| {
            digits
                .get(at..at + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or_else(|| BadRequest(format!("bad hex {digits:?}")))
        })
        .collect()
}

fn signal(signal: &Signal) -> Value {
    let key = |stage| {
        let (status, lowers, label, other) = signal.key(stage);
        Value::List(vec![
            string(status),
            Value::Bool(lowers),
            Value::Bool(label),
            Value::Bool(other),
        ])
    };
    dict([
        ("status", string(signal.status.as_str())),
        ("lowered", strings(&signal.lowered)),
        ("label_clause", Value::Bool(signal.label_clause)),
        ("other", Value::Bool(signal.other)),
        ("holds_plan", Value::Bool(signal.holds(Stage::Plan))),
        (
            "holds_implementation",
            Value::Bool(signal.holds(Stage::Implementation)),
        ),
        ("key_plan", key(Stage::Plan)),
        ("key_implementation", key(Stage::Implementation)),
    ])
}

fn choice(choice: &Choice) -> Value {
    dict([
        ("kind", string(choice.kind.name())),
        ("harness", optional(choice.harness.as_ref())),
        ("lowered", Value::Bool(choice.lowered)),
        ("reason", string(choice.reason.as_str())),
        ("signal", choice.signal.as_ref().map_or(Value::None, signal)),
    ])
}

fn stage(value: &Value) -> Result<Stage, BadRequest> {
    Stage::from_name(text(value)?).ok_or_else(|| BadRequest("an unknown stage".to_owned()))
}

fn families(value: &Value) -> Result<Option<BTreeSet<&str>>, BadRequest> {
    match value {
        Value::None => Ok(None),
        other => Ok(Some(
            list(other)?.iter().map(text).collect::<Result<_, _>>()?,
        )),
    }
}

fn assignments(value: Option<&Value>) -> Result<Vec<(String, String)>, BadRequest> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    items(value)?
        .iter()
        .map(|(role, value)| Ok((role.clone(), text(value)?.to_owned())))
        .collect()
}

fn options(spec: &Value) -> Result<RoutingOptions, Failure> {
    let mut options = RoutingOptions::default();
    options.overrides.cli_role_harnesses = assignments(spec.get("harnesses"))?;
    options.overrides.cli_role_models = assignments(spec.get("models"))?;
    options.overrides.cli_role_efforts = assignments(spec.get("efforts"))?;
    if let Some(source) = spec.get("config") {
        let parsed = routing::parse_routing_config(text(source)?, "cli.json")
            .map_err(|e| Failure::Raised(e.into()))?;
        options.overrides.config = Some(parsed);
    }
    RoutingOptions::new(options)
        .map_err(|e| Failure::Case(BadRequest(format!("the routing options: {e:?}"))))
}

fn review_call(name: &str, args: &[Value]) -> Answer {
    Ok(match name {
        "constants" => dict([
            (
                "modes",
                strings([
                    review::MODE_AUTO,
                    review::MODE_CROSS_MODEL,
                    review::MODE_SINGLE_PROVIDER,
                    review::MODE_MANUAL,
                ]),
            ),
            ("unavailable", string(review::REVIEW_MODE_UNAVAILABLE)),
            ("claude_family", string(review::CLAUDE_FAMILY)),
            ("same_provider", string(review::SAME_PROVIDER_HARNESS)),
            ("check_id", string(review::CHECK_ID)),
        ]),
        "harness_family" => optional(review::harness_family(word(args, 0)?)),
        "read_signal" => signal(&review::read_signal(word(args, 0)?, word(args, 1)?)),
        "signal_of_checks" => {
            let checks = list(arg(args, 0)?)?
                .iter()
                .map(|check| {
                    let fields = list(check)?;
                    Ok(Check {
                        id: word(fields, 0)?.to_owned(),
                        status: word(fields, 1)?.to_owned(),
                        detail: word(fields, 2)?.to_owned(),
                    })
                })
                .collect::<Result<Vec<_>, BadRequest>>()?;
            review::signal_of_checks(&checks)
                .as_ref()
                .map_or(Value::None, signal)
        }
        "worker_families" => strings(review::worker_families(&options(arg(args, 0)?)?)?),
        "distinct_harness" => {
            let workers = families(arg(args, 1)?)?;
            optional(review::distinct_harness(
                maybe(arg(args, 0)?)?,
                workers.as_ref(),
            )?)
        }
        "needs_signal" => {
            let workers = families(arg(args, 2)?)?;
            Value::Bool(review::needs_signal(
                word(args, 0)?,
                maybe(arg(args, 1)?)?,
                workers.as_ref(),
            )?)
        }
        "choose" => {
            let read = match arg(args, 3)? {
                Value::None => None,
                pair => {
                    let pair = list(pair)?;
                    Some(review::read_signal(word(pair, 0)?, word(pair, 1)?))
                }
            };
            let workers = families(arg(args, 4)?)?;
            choice(&review::choose(
                word(args, 0)?,
                maybe(arg(args, 1)?)?,
                stage(arg(args, 2)?)?,
                read.as_ref(),
                workers.as_ref(),
            )?)
        }
        "mixed_lane_reason" => string(review::mixed_lane_reason(
            &options(arg(args, 0)?)?,
            maybe(arg(args, 1)?)?,
            stage(arg(args, 2)?)?,
        )?),
        "remedies" => string(review::remedies(word(args, 0)?, stage(arg(args, 1)?)?)),
        "distinct_refusal_message" => string(review::distinct_refusal_message(
            word(args, 0)?,
            stage(arg(args, 1)?)?,
            word(args, 2)?,
        )),
        _ => return Err(BadRequest(format!("unknown call review.{name}")).into()),
    })
}

fn settings_call(name: &str, args: &[Value]) -> Answer {
    let at = || word(args, 0).map(Path::new);
    Ok(match name {
        "table" => table(),
        "load" => file(&settings::load(at()?)?),
        "fill" => file(&settings::fill(at()?)?),
        "empty" => file(&settings::empty(at()?)?),
        "clean" => {
            let (loaded, removed) = settings::clean(at()?)?;
            Value::List(vec![file(&loaded), strings(removed)])
        }
        "resolve" => effective(&resolved(args)?),
        "resolve_path" => {
            let env: Option<BTreeMap<OsString, OsString>> = match arg(args, 1)? {
                Value::None => None,
                env => Some(
                    items(env)?
                        .iter()
                        .map(|(k, v)| Ok((k.into(), text(v)?.into())))
                        .collect::<Result<_, BadRequest>>()?,
                ),
            };
            let found = settings::resolve_path(
                maybe(arg(args, 0)?)?.map(Path::new),
                env.as_ref(),
                maybe(arg(args, 2)?)?.map(Path::new),
            )?;
            string(path_text(&found))
        }
        "apply" => {
            settings::apply_process_defaults(&resolved(args)?);
            Value::Dict(settings::process_values())
        }
        "process_defaults" => {
            let guard = settings::process_defaults(items(arg(args, 0)?)?);
            let inside = Value::Dict(settings::process_values());
            drop(guard);
            dict([
                ("inside", inside),
                ("after", Value::Dict(settings::process_values())),
            ])
        }
        _ => return Err(BadRequest(format!("unknown call settings.{name}")).into()),
    })
}

fn refused(error: Raised) -> Value {
    match error {
        Raised::Refusal(e) => dict([(
            "refused",
            dict([
                ("class", string(e.kind.class_name())),
                ("code", string(e.kind.code())),
                ("message", string(e.message)),
                ("evidence", Value::Dict(e.evidence)),
            ]),
        )]),
        Raised::Exception(e) => {
            dict([("raised", string(format!("{}: {}", e.class(), e.message())))])
        }
    }
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    runtime::fix_token("0123456789abcdef");
    let mut seen = Seen::default();
    let mut answers = Vec::new();
    for call in list(args.required(0, "requests")?)? {
        let [name, args @ ..] = list(call)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        let answer = match text(name)?.split_once('.') {
            Some(("settings", name)) => settings_call(name, args),
            Some(("review", name)) => review_call(name, args),
            Some(("scene", name)) => scene(name, args, &mut seen),
            _ => return Err(BadRequest(format!("no module of {name:?}"))),
        };
        answers.push(match answer {
            Ok(value) => dict([("ok", value)]),
            Err(Failure::Raised(error)) => refused(error),
            Err(Failure::Case(error)) => return Err(error),
        });
    }
    Ok(Outcome::Value(Value::List(answers)))
}
