//! Discover models from a harness CLI and cache its answer.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use workflow_core::clock::format_utc_stamp;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::{decode_utf8_strict, os::py_parent};

use crate::anchor::OWNERSHIP_VAR;
use crate::functional_review::SYSTEM_PATH;
use crate::gitrepo::subprocess::{environ, Environment};
use crate::review::{self, interpreter_dir, ReviewError, RunResult};
use crate::routing::{
    ModelDiscovery, SOURCE_CACHE, SOURCE_DISCOVERED, SOURCE_NOT_LOOKED_UP, SOURCE_STALE,
    SOURCE_UNAVAILABLE, SOURCE_UNSUPPORTED,
};
use crate::runtime;
use crate::telemetry::parse_time;
use crate::value::{loads, Value};

pub const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
pub const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
pub const MAX_ANSWER_BYTES: usize = 1 << 20;
pub const CACHE_SCHEMA_VERSION: i64 = 1;
pub const CACHE_DIR: &str = "model-catalog";

const CODEX: &str = "codex";
const CODEX_ARGS: [&str; 2] = ["debug", "models"];

fn stamp(now: SystemTime) -> String {
    let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    format_utc_stamp(seconds.as_secs() as i64)
}

/// Why an answer could not be read, or an exception that should propagate.
#[derive(Clone, Debug)]
pub enum AnswerError {
    Unreadable(String),
    Raised(WorkflowError),
}

fn slug(value: &Value) -> Option<&str> {
    match value {
        Value::Str(s) if !s.is_empty() && !s.starts_with('-') => Some(s),
        _ => None,
    }
}

/// Read the listed slugs in the order of their first occurrence.
pub fn parse_answer(raw: &[u8]) -> Result<Vec<String>, AnswerError> {
    use AnswerError::Unreadable;

    if raw.len() > MAX_ANSWER_BYTES {
        return Err(Unreadable(format!(
            "the answer is over {MAX_ANSWER_BYTES} bytes"
        )));
    }
    let text = decode_utf8_strict(raw)
        .map_err(|exc| Unreadable(format!("the answer is not JSON: {exc}")))?;
    let data = loads(&text).map_err(|exc| Unreadable(format!("the answer is not JSON: {exc}")))?;
    let Some(Value::List(entries)) = data.get("models") else {
        return Err(Unreadable("the answer has no 'models' list".into()));
    };
    let mut seen = HashSet::new();
    let mut listed = Vec::new();
    for entry in entries {
        let Value::Dict(_) = entry else {
            return Err(Unreadable("a model entry is not an object".into()));
        };
        if !matches!(entry.get("visibility"), Some(Value::Str(s)) if s == "list") {
            continue;
        }
        let value = entry.get("slug").unwrap_or(&Value::None);
        let Some(slug) = slug(value) else {
            let repr = value.py_repr().map_err(AnswerError::Raised)?;
            return Err(Unreadable(format!(
                "a model slug {repr} is not a non-empty string that avoids a leading '-'"
            )));
        };
        if seen.insert(slug) {
            listed.push(slug.to_owned());
        }
    }
    if listed.is_empty() {
        return Err(Unreadable("the answer lists no model".into()));
    }
    Ok(listed)
}

struct Cached {
    models: Vec<String>,
    fetched_at: String,
    fetched: SystemTime,
}

impl Cached {
    fn from_value(data: &Value) -> Option<Self> {
        if data.get("schema_version")? != &Value::int(CACHE_SCHEMA_VERSION) {
            return None;
        }
        let stamp = data.get("fetched_at")?;
        let Value::Str(fetched_at) = stamp else {
            return None;
        };
        let seconds = parse_time(stamp)?.unix_seconds();
        let fetched = if seconds < 0 {
            UNIX_EPOCH - Duration::from_secs(seconds.unsigned_abs())
        } else {
            UNIX_EPOCH + Duration::from_secs(seconds as u64)
        };
        let Value::List(models) = data.get("models")? else {
            return None;
        };
        if models.is_empty() {
            return None;
        }
        let models = models
            .iter()
            .map(|m| slug(m).map(str::to_owned))
            .collect::<Option<_>>()?;
        Some(Self {
            models,
            fetched_at: fetched_at.clone(),
            fetched,
        })
    }

    /// A time in the future is never fresh.
    fn is_fresh(&self, now: SystemTime) -> bool {
        now.duration_since(self.fetched)
            .is_ok_and(|age| age < CACHE_TTL)
    }

    fn record(self, source: &str, reason: Option<String>) -> ModelDiscovery {
        ModelDiscovery {
            models: self.models,
            source: source.into(),
            fetched_at: Some(self.fetched_at),
            reason,
        }
    }
}

fn read_cache(path: &Path) -> review::Result<Option<Cached>> {
    match runtime::read_json(path) {
        Ok(data) => Ok(data.as_ref().and_then(Cached::from_value)),
        Err(exc)
            if ["ValueError", "RecursionError", "OSError"]
                .iter()
                .any(|class| exc.is_a(class)) =>
        {
            Ok(None)
        }
        Err(exc) => Err(exc.into()),
    }
}

fn environment(binary: &Path, inherited: &Environment) -> Result<Environment, WorkflowError> {
    let mut path = py_parent(binary).into_os_string();
    if let Some(interp) = interpreter_dir(binary).filter(|dir| dir.as_os_str() != path) {
        path.push(":");
        path.push(interp);
    }
    path.push(":");
    path.push(SYSTEM_PATH);

    let mut env = Environment::from([("PATH".into(), path)]);
    for name in ["HOME", "CODEX_HOME"] {
        if let Some(value) = inherited.get(std::ffi::OsStr::new(name)) {
            env.insert(name.into(), value.clone());
        }
    }
    let tag = format!(
        "model-lookup-{}-{}",
        std::process::id(),
        runtime::random_hex(8)?
    );
    let mut value = inherited
        .get(std::ffi::OsStr::new(OWNERSHIP_VAR))
        .cloned()
        .unwrap_or_default();
    if !value.is_empty() {
        value.push(":");
    }
    value.push(tag);
    env.insert(OWNERSHIP_VAR.into(), value);
    Ok(env)
}

fn run_lookup(
    runtime_root: &Path,
    run: impl FnOnce(&[OsString], &Path, &Environment, Duration) -> review::Result<RunResult>,
    resolve: impl FnOnce(&str) -> review::Result<PathBuf>,
    inherited: Option<&Environment>,
) -> review::Result<Result<Vec<String>, String>> {
    let binary = match resolve(CODEX) {
        Ok(binary) => binary,
        Err(ReviewError::Raised(exc)) => {
            return Ok(Err(format!("{CODEX} cannot be resolved: {exc}")));
        }
        Err(exc) => return Err(exc),
    };
    let env = match inherited {
        Some(env) => environment(&binary, env),
        None => environment(&binary, &environ()),
    };
    let command = [
        binary.into_os_string(),
        CODEX_ARGS[0].into(),
        CODEX_ARGS[1].into(),
    ];
    let result = match env
        .map_err(ReviewError::from)
        .and_then(|env| run(&command, runtime_root, &env, LOOKUP_TIMEOUT))
    {
        Ok(result) => result,
        Err(ReviewError::Raised(exc)) if exc.is_a("OSError") => {
            return Ok(Err(format!("{CODEX} could not be started: {exc}")));
        }
        Err(exc) => return Err(exc),
    };
    let args = CODEX_ARGS.join(" ");
    if result.timed_out {
        return Ok(Err(format!(
            "{args} did not answer within {} seconds",
            LOOKUP_TIMEOUT.as_secs()
        )));
    }
    if result.exit_code != Some(0) {
        let code = result
            .exit_code
            .map_or_else(|| "None".into(), |code| code.to_string());
        return Ok(Err(format!("{args} exited with {code}")));
    }
    match parse_answer(&result.stdout) {
        Ok(models) => Ok(Ok(models)),
        Err(AnswerError::Unreadable(reason)) => Ok(Err(reason)),
        Err(AnswerError::Raised(exc)) => Err(exc.into()),
    }
}

fn without_models(source: &str, reason: String) -> ModelDiscovery {
    ModelDiscovery {
        models: Vec::new(),
        source: source.into(),
        fetched_at: None,
        reason: Some(reason),
    }
}

/// Read the cache or ask the harness. A failed refresh can still use a stale cache.
/// The caller supplies the bounded runner and resolver.
pub fn lookup(
    harness_name: &str,
    runtime_root: &Path,
    now: SystemTime,
    run: impl FnOnce(&[OsString], &Path, &Environment, Duration) -> review::Result<RunResult>,
    resolve: impl FnOnce(&str) -> review::Result<PathBuf>,
    allow_run: bool,
    inherited: Option<&Environment>,
) -> review::Result<ModelDiscovery> {
    if harness_name != CODEX {
        return Ok(without_models(
            SOURCE_UNSUPPORTED,
            "the harness has no model lookup".into(),
        ));
    }
    let cache_path = Path::new(CACHE_DIR).join(format!("{harness_name}.json"));
    match read_cache(&runtime_root.join(&cache_path))? {
        Some(cache) if cache.is_fresh(now) => Ok(cache.record(SOURCE_CACHE, None)),
        cached if allow_run => refresh(
            runtime_root,
            &cache_path,
            now,
            run_lookup(runtime_root, run, resolve, inherited)?,
            cached,
        ),
        Some(cache) => Ok(cache.record(
            SOURCE_STALE,
            Some("the cache is stale and no lookup was run".into()),
        )),
        None => Ok(without_models(
            SOURCE_NOT_LOOKED_UP,
            "no lookup was run".into(),
        )),
    }
}

fn refresh(
    root: &Path,
    path: &Path,
    now: SystemTime,
    answer: Result<Vec<String>, String>,
    cached: Option<Cached>,
) -> review::Result<ModelDiscovery> {
    let models = match answer {
        Ok(models) => models,
        Err(reason) => {
            return Ok(match cached {
                Some(cache) => cache.record(SOURCE_STALE, Some(reason)),
                None => without_models(SOURCE_UNAVAILABLE, reason),
            })
        }
    };
    let fetched_at = stamp(now);
    let cache = Value::Dict(vec![
        ("schema_version".into(), Value::int(CACHE_SCHEMA_VERSION)),
        ("fetched_at".into(), Value::Str(fetched_at.clone())),
        (
            "models".into(),
            Value::List(models.iter().cloned().map(Value::Str).collect()),
        ),
    ]);
    runtime::write_json_best_effort(root, path, &cache);
    Ok(ModelDiscovery {
        models,
        source: SOURCE_DISCOVERED.into(),
        fetched_at: Some(fetched_at),
        reason: None,
    })
}
