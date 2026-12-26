//! Exercise usage probes in isolated homes with fake providers.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_platform::process::{Accepts, Interrupts};

use super::contract::dict;
use super::functional::{answered, field, items, number, optional, raw, string};
use super::functional_run::{all_shown, shown};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::review::{Bounds, JobLayout, ReviewError, RunResult};
use crate::usage_probe::{self, ProbeResult, Refresh};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("usage_probe.scenes", scenes)];

fn show_probe(result: ProbeResult) -> Value {
    dict(vec![
        ("provider", string(result.provider)),
        ("outcome", string(result.outcome)),
        ("detail", optional(result.detail)),
        ("readings", Value::List(result.readings)),
        ("credentials", optional(result.credentials)),
    ])
}

fn script(spec: &Value) -> Result<Result<RunResult, ReviewError>, BadRequest> {
    if let Some(error) = spec.get("error") {
        let error = match text(error)? {
            "interrupt" => ReviewError::Interrupted,
            "permission" => WorkflowError::builtin("PermissionError", "scripted denial").into(),
            "value" => WorkflowError::builtin("ValueError", "scripted bad value").into(),
            other => return Err(BadRequest(format!("unknown scripted error {other}"))),
        };
        return Ok(Err(error));
    }
    let bytes = |key| {
        spec.get(key)
            .map(raw)
            .transpose()
            .map(Option::unwrap_or_default)
    };
    let exit_code = match spec.get("exit") {
        Some(Value::None) => None,
        Some(exit) => Some(i32::try_from(number(exit)?).map_err(|e| BadRequest(e.to_string()))?),
        None => Some(0),
    };
    Ok(Ok(RunResult {
        exit_code,
        timed_out: field(spec, "timed_out").truthy(),
        stdout: bytes("stdout")?,
        stderr: bytes("stderr")?,
        pid: 1,
        pgid: 1,
    }))
}

fn show_run(command: &[OsString], bounds: &Bounds<'_>, holds: bool) -> Value {
    dict(vec![
        ("argv", all_shown(command)),
        ("cwd", shown(bounds.cwd)),
        (
            "env",
            Value::Dict(
                bounds
                    .env
                    .iter()
                    .map(|(key, value)| (key.to_string_lossy().into_owned(), shown(value)))
                    .collect(),
            ),
        ),
        (
            "timeout_ms",
            Value::Int(bounds.timeout.as_millis().to_string()),
        ),
        ("stdin", optional(bounds.stdin_text)),
        ("hold", Value::Bool(holds)),
    ])
}

fn scene(spec: &Value, interrupts: &Interrupts) -> Result<Value, BadRequest> {
    let place = Path::new(text(field(spec, "place"))?);
    let root = place.join("runtime");
    let mut calls = Vec::new();
    let result = if let Some(config) = spec.get("composed") {
        usage_probe::check_probe_composed(config, Path::new("/private")).map(|()| Value::None)
    } else if field(spec, "sweep").truthy() {
        usage_probe::sweep_stale(&root, Some(number(field(spec, "now"))? as f64), interrupts)
            .map(|names| all_shown(&names))
    } else {
        let codex = place.join("operator-codex");
        let claude = place.join("operator-claude");
        let system = place.join("system");
        let mut options = Refresh::new(&root, &codex, &claude);
        options.codex.system_dir = &system;
        options.claude.system_dir = &system;
        options.codex.binary = text(field(spec, "codex_binary"))?;
        options.claude.binary = text(field(spec, "claude_binary"))?;
        options.now = Some(number(field(spec, "now"))? as f64);
        if let Some(ms) = spec.get("timeout_ms") {
            let ms = u64::try_from(number(ms)?).map_err(|e| BadRequest(e.to_string()))?;
            options.timeout = Duration::from_millis(ms);
        }
        let mut scripts = Vec::new();
        if let Some(Value::Dict(given)) = spec.get("script") {
            for (kind, entry) in given {
                scripts.push((kind, script(entry)?));
            }
        }
        let mut run = |command: &[OsString], bounds: &Bounds<'_>, holds: Option<Accepts<'_>>| {
            calls.push(show_run(command, bounds, holds.is_some()));
            let kind = command.get(1).and_then(|part| part.to_str());
            if let Some((_, answer)) = scripts.iter().find(|(name, _)| Some(name.as_str()) == kind)
            {
                answer.clone()
            } else {
                usage_probe::run_probe(command, bounds, holds, interrupts)
            }
        };
        if field(spec, "compose_only").truthy() {
            let layout = JobLayout {
                area: usage_probe::AREA,
                ..JobLayout::new(&root, "codex-000000000001")
            };
            let tree = layout.tree();
            let bounds = Bounds {
                cwd: &tree,
                env: &Default::default(),
                timeout: options.timeout,
                stdin_text: None,
            };
            let command =
                usage_probe::codex_compose_argv(Path::new("codex"), usage_probe::CODEX_EFFORT);
            usage_probe::compose_config(&command, &bounds, &mut run)
        } else {
            let providers = items(field(spec, "providers"))?
                .iter()
                .map(text)
                .collect::<Result<Vec<_>, _>>()?;
            let mut id = 0;
            usage_probe::refresh_with_ids(&providers, &options, interrupts, &mut run, || {
                id += 1;
                Ok(format!("{id:012x}"))
            })
            .map(|results| {
                Value::Dict(
                    results
                        .into_iter()
                        .map(|result| (result.provider.into(), show_probe(result)))
                        .collect(),
                )
            })
        }
    };
    let (kind, value) = answered(result.map_err(|error| {
        let error: crate::functional_review::ReviewError = error.into();
        error.into()
    }))?;
    Ok(dict(vec![
        ("result", dict(vec![(kind, value)])),
        ("calls", Value::List(calls)),
    ]))
}

fn scenes(args: &Args) -> Result<Outcome, BadRequest> {
    let scenes = items(args.required(0, "scenes")?)?;
    let interrupts = if scenes.iter().any(|scene| field(scene, "signal").truthy()) {
        Interrupts::install().map_err(|e| BadRequest(e.to_string()))?
    } else {
        Interrupts::never()
    };
    let answers = scenes
        .iter()
        .map(|spec| scene(spec, &interrupts))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Outcome::Value(Value::List(answers)))
}
