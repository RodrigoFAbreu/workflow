//! Refresh provider limits with one bounded probe in each provider's private home.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{mkdir_parents_exist_ok, py_normalize, scandir_names, str_units};
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::process::{Accepts, Interrupts};

use crate::errors::ErrorKind;
use crate::gitrepo::Environment;
use crate::pynum::format_g;
use crate::review::compose::{compose_requests, read_composed, tail, ANSWER_ID};
use crate::review::{self, Bounds, Disposition, JobLayout, ReviewError, RunResult};
use crate::runtime::{self, Raised};
use crate::value::{self, Value};
use crate::{harness, usage};

pub const PROMPT: &str = "Reply with the single word: ok";
pub const TIMEOUT: Duration = Duration::from_secs(120);
pub const AREA: &str = "usage-probe";
pub const STALE_SECONDS: f64 = 300.0;

pub const CLAUDE_MODEL: &str = "haiku";
pub const CODEX_MODEL: &str = "gpt-6.1-sol";
pub const CLAUDE_EFFORT: &str = harness::CLAUDE_CODE.efforts[0];
pub const CODEX_EFFORT: &str = harness::CODEX.efforts[0];

const fn declares(models: &[&str], model: &str) -> bool {
    let mut index = 0;
    while index < models.len() {
        let own = models[index].as_bytes();
        let wanted = model.as_bytes();
        if own.len() == wanted.len() {
            let mut byte = 0;
            while byte < own.len() && own[byte] == wanted[byte] {
                byte += 1;
            }
            if byte == own.len() {
                return true;
            }
        }
        index += 1;
    }
    false
}

const _: () = assert!(
    declares(harness::CLAUDE_CODE.models, CLAUDE_MODEL)
        && declares(harness::CODEX.models, CODEX_MODEL),
    "the usage probes name 'haiku' and 'gpt-6.1-sol', which controller/harness.py no longer declares"
);

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// The Claude probe reads its prompt on standard input.
pub fn claude_argv(binary: &Path, effort: &str) -> Vec<OsString> {
    let mut command = vec![py_normalize(binary).into_os_string()];
    command.extend(
        [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--setting-sources",
            "",
            "--strict-mcp-config",
            "--mcp-config",
            r#"{"mcpServers":{}}"#,
            "--tools",
            "",
            "--max-turns",
            "1",
            "--disable-slash-commands",
            "--model",
            CLAUDE_MODEL,
            "--effort",
            effort,
        ]
        .map(OsString::from),
    );
    command
}

fn codex_common(binary: &Path, kind: &str, effort: &str) -> Vec<OsString> {
    let mut command = vec![
        py_normalize(binary).into_os_string(),
        kind.into(),
        "--strict-config".into(),
    ];
    for feature in review::DISABLED_FEATURES {
        command.extend(["--disable".into(), OsString::from(feature)]);
    }
    for item in [
        r#"model_provider="openai""#.to_owned(),
        "notify=[]".to_owned(),
        r#"web_search="disabled""#.to_owned(),
        format!(r#"model="{CODEX_MODEL}""#),
        format!(r#"model_reasoning_effort="{effort}""#),
        r#"approval_policy="never""#.to_owned(),
        "skills.bundled.enabled=false".to_owned(),
    ] {
        command.extend(["-c".into(), OsString::from(item)]);
    }
    command
}

/// The Codex probe runs read-only and writes its session to its private home.
pub fn codex_exec_argv(binary: &Path, tree: &Path, effort: &str, prompt: &str) -> Vec<OsString> {
    let mut command = codex_common(binary, "exec", effort);
    command.extend(
        [
            "-s",
            "read-only",
            "--skip-git-repo-check",
            "--ignore-rules",
            "--color",
            "never",
            "-C",
        ]
        .map(OsString::from),
    );
    command.extend([py_normalize(tree).into_os_string(), prompt.into()]);
    command
}

/// The composing command uses the probe's configuration overrides.
pub fn codex_compose_argv(binary: &Path, effort: &str) -> Vec<OsString> {
    let mut command = codex_common(binary, "app-server", effort);
    command.extend(["--listen".into(), OsString::from("stdio://")]);
    command
}

/// Which command line to check.
pub enum ProbeCommand {
    Claude,
    Exec,
    Compose,
}

impl ProbeCommand {
    fn name(&self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Exec => "exec",
            Self::Compose => "app-server",
        }
    }
}

/// Refuse the first difference from the pinned command line.
pub fn check_probe_argv(
    kind: ProbeCommand,
    command: &[OsString],
    tree: Option<&Path>,
    effort: Option<&str>,
) -> review::Result<()> {
    let name = kind.name();
    let binary = command.first().map_or_else(|| Path::new(name), Path::new);
    let effort = effort.filter(|effort| !effort.is_empty());
    let expected = match kind {
        ProbeCommand::Claude => claude_argv(binary, effort.unwrap_or(CLAUDE_EFFORT)),
        ProbeCommand::Exec => codex_exec_argv(
            binary,
            tree.unwrap_or_else(|| Path::new(".")),
            effort.unwrap_or(CODEX_EFFORT),
            PROMPT,
        ),
        ProbeCommand::Compose => codex_compose_argv(binary, effort.unwrap_or(CODEX_EFFORT)),
    };
    let refused = |message, entry: &OsStr| {
        review::refuse(
            message,
            vec![
                ("check", text("argv")),
                ("entry", text(runtime::raw_text(Path::new(entry)))),
            ],
        )
    };
    let shown =
        |arg: &OsStr| workflow_core::pyfmt::py_repr_code_points(&str_units(arg.as_encoded_bytes()));
    for (index, want) in expected.iter().enumerate() {
        let have = command.get(index);
        if have != Some(want) {
            let have = have.map_or_else(|| "None".to_owned(), |arg| shown(arg));
            let message = format!(
                "the {name} probe command line differs from the pinned one at element {index}: {have}, expected {}",
                shown(want),
            );
            return Err(refused(message, want));
        }
    }
    if let Some(extra) = command.get(expected.len()) {
        let message = format!(
            "the {name} probe command line carries the extra element {}",
            shown(extra)
        );
        return Err(refused(message, extra));
    }
    Ok(())
}

fn effective(message: impl Into<String>, evidence: Vec<(&str, Value)>) -> ReviewError {
    review::refuse(
        message,
        std::iter::once(("check", text("effective")))
            .chain(evidence)
            .collect(),
    )
}

/// A runner can keep stdin open until the composing command answers.
pub type Runner<'a> =
    dyn FnMut(&[OsString], &Bounds<'_>, Option<Accepts<'_>>) -> review::Result<RunResult> + 'a;

/// Read the first config/read answer from the composing command.
pub(crate) fn compose_config(
    command: &[OsString],
    bounds: &Bounds<'_>,
    run: &mut Runner<'_>,
) -> review::Result<Value> {
    let requests = compose_requests(bounds.cwd)?;
    let bounds = Bounds {
        stdin_text: Some(&requests),
        ..*bounds
    };
    let mut accepts = |output: &[u8]| review::answered(output, ANSWER_ID);
    read_composed(&run(command, &bounds, Some(&mut accepts))?)
}

fn check_layer(layer: &Value, codex_home: &Path) -> review::Result<()> {
    let name = layer.get("name").unwrap_or(&Value::None);
    let kind = name.get("type").unwrap_or(&Value::None);
    review::hashable(kind, "dict key")?;
    let Some(&(kind, disposition)) = review::CONFIG_SOURCES
        .iter()
        .find(|(source, _)| kind == &text(*source))
    else {
        return Err(effective(
            format!(
                "the composed configuration has a layer of the unknown type {}",
                kind.py_repr()?
            ),
            vec![("entry", text(kind.py_str()?)), ("source", name.clone())],
        ));
    };
    let refused = |message, leaf: Option<String>| {
        let mut evidence = vec![("entry", text(kind))];
        evidence.extend(leaf.map(|leaf| ("key", text(leaf))));
        evidence.push(("source", name.clone()));
        effective(message, evidence)
    };
    let label = match disposition {
        Disposition::Managed => Some("managed"),
        Disposition::Absent => Some("absent"),
        _ => None,
    };
    let config = layer.get("config").filter(|config| config.truthy());
    if let (Some(label), Some(config)) = (label, config) {
        let leaf = review::flatten(config, "")
            .into_iter()
            .filter(|(leaf, value)| !leaf.is_empty() && !review::is_approved(leaf, value))
            .map(|(leaf, _)| leaf)
            .min();
        if let Some(leaf) = leaf {
            let message =
                format!("the {kind} layer sets {leaf}, which no {label} layer may supply");
            return Err(refused(message, Some(leaf)));
        }
    }
    if kind == "project" && !layer.get("disabledReason").is_some_and(Value::truthy) {
        return Err(refused("a project layer is enabled".to_owned(), None));
    }
    let user_config = py_normalize(&codex_home.join("config.toml"));
    let private_config = match (name.get("file"), user_config.to_str()) {
        (Some(Value::Str(file)), Some(expected)) => file == expected,
        _ => false,
    };
    if kind == "user" && !private_config {
        return Err(refused(
            "the user layer is not the private home's config.toml".to_owned(),
            None,
        ));
    }
    Ok(())
}

/// Refuse layers, tools and origins outside the probe's allowlist.
pub fn check_probe_composed(composed: &Value, codex_home: &Path) -> review::Result<()> {
    let (Some(config @ Value::Dict(_)), Some(Value::Dict(origins)), Some(Value::List(layers))) = (
        composed.get("config"),
        composed.get("origins"),
        composed.get("layers"),
    ) else {
        return Err(effective(
            "the composed configuration is not a config/read result with layers",
            vec![],
        ));
    };
    for layer in layers {
        check_layer(layer, codex_home)?;
    }
    for key in ["mcp_servers", "hooks", "notify"] {
        if let Some(value) = config.get(key).filter(|value| value.truthy()) {
            return Err(effective(
                format!("the composed configuration sets {key}"),
                vec![
                    ("key", text(key)),
                    ("value", value.clone()),
                    ("source", review::origin(origins, key).clone()),
                ],
            ));
        }
    }
    let leaves = value::dict_from_pairs(review::flatten(config, ""));
    for (name, origin) in review::sorted(origins) {
        let source = origin.get("name").unwrap_or(origin);
        let kind = source.get("type").unwrap_or(&Value::None);
        review::hashable(kind, "set element")?;
        if !review::ORIGIN_ALLOWED
            .iter()
            .any(|allowed| kind == &text(*allowed))
        {
            return Err(effective(
                format!(
                    "the composed configuration sets {name} from a {} layer",
                    kind.py_str()?
                ),
                vec![
                    ("key", text(name)),
                    ("value", leaves.get(name).unwrap_or(&Value::None).clone()),
                    ("source", origin.clone()),
                ],
            ));
        }
    }
    Ok(())
}

/// The result of one provider probe.
#[derive(Clone, Debug)]
pub struct ProbeResult {
    pub provider: &'static str,
    pub outcome: &'static str,
    pub detail: Option<String>,
    pub readings: Vec<Value>,
    pub credentials: Option<&'static str>,
}

impl ProbeResult {
    fn new(provider: &'static str, outcome: &'static str, detail: Option<String>) -> Self {
        Self {
            provider,
            outcome,
            detail,
            readings: Vec::new(),
            credentials: None,
        }
    }
}

fn finish(
    provider: &'static str,
    run: RunResult,
    readings: Vec<Value>,
    timeout: Duration,
) -> ProbeResult {
    let (outcome, detail) = if run.timed_out {
        (
            "timed_out",
            format!(
                "the probe passed its {}-second deadline",
                format_g(timeout.as_secs_f64())
            ),
        )
    } else if run.exit_code != Some(0) {
        let output = String::from_utf8_lossy(&run.stderr).into_owned()
            + &String::from_utf8_lossy(&run.stdout);
        let code = run
            .exit_code
            .map_or_else(|| "None".to_owned(), |code| code.to_string());
        ("failed", format!("exit {code}: {}", tail(&output)))
    } else if readings.is_empty() {
        (
            "no_reading",
            "the probe's own record holds no rate limit".to_owned(),
        )
    } else {
        return ProbeResult {
            readings,
            ..ProbeResult::new(provider, "ok", None)
        };
    };
    ProbeResult::new(provider, outcome, Some(detail))
}

/// One provider's operator home, program and system configuration.
pub struct ProviderOptions<'a> {
    pub home: &'a Path,
    pub binary: &'a str,
    pub system_dir: &'a Path,
}

/// Inputs shared by a refresh. The optional time is for the stale-layout sweep.
pub struct Refresh<'a> {
    pub runtime_root: &'a Path,
    pub codex: ProviderOptions<'a>,
    pub claude: ProviderOptions<'a>,
    pub timeout: Duration,
    pub now: Option<f64>,
}

impl<'a> Refresh<'a> {
    /// Set the two operator homes and use the providers' standard programs and system directories.
    pub fn new(runtime_root: &'a Path, codex_home: &'a Path, claude_home: &'a Path) -> Self {
        Self {
            runtime_root,
            codex: ProviderOptions {
                home: codex_home,
                binary: "codex",
                system_dir: Path::new(review::SYSTEM_LAYER_DIR),
            },
            claude: ProviderOptions {
                home: claude_home,
                binary: "claude",
                system_dir: Path::new(review::CLAUDE_SYSTEM_LAYER_DIR),
            },
            timeout: TIMEOUT,
            now: None,
        }
    }
}

#[derive(Clone, Copy)]
enum Provider {
    Codex,
    Claude,
}

impl Provider {
    fn name(self) -> &'static str {
        match self {
            Self::Codex => usage::PROVIDER_CODEX,
            Self::Claude => usage::PROVIDER_CLAUDE,
        }
    }

    fn credentials(self) -> &'static review::CredentialPlace {
        match self {
            Self::Codex => &review::CODEX_CREDENTIALS,
            Self::Claude => &review::CLAUDE_CREDENTIALS,
        }
    }
}

fn check_interrupt(interrupts: &Interrupts) -> review::Result<()> {
    interrupts.check().map_err(|_| ReviewError::Interrupted)
}

fn launch(
    provider: Provider,
    layout: &JobLayout,
    binary: &Path,
    system_dir: &Path,
    bounds: &Bounds<'_>,
    interrupts: &Interrupts,
    run: &mut Runner<'_>,
) -> review::Result<ProbeResult> {
    let reading;
    let made = match provider {
        Provider::Claude => {
            review::check_claude_home(layout)?;
            review::check_claude_outside_layers(system_dir)?;
            let command = claude_argv(binary, CLAUDE_EFFORT);
            check_probe_argv(ProbeCommand::Claude, &command, None, None)?;
            check_interrupt(interrupts)?;
            let made = run(
                &command,
                &Bounds {
                    stdin_text: Some(PROMPT),
                    ..*bounds
                },
                None,
            )?;
            check_interrupt(interrupts)?;
            reading =
                usage::read_claude_stream(usage::ClaudeSource::Bytes(&made.stdout), &Value::None)?;
            made
        }
        Provider::Codex => {
            review::check_outside_layers(system_dir)?;
            review::check_home(layout)?;
            let compose = codex_compose_argv(binary, CODEX_EFFORT);
            check_probe_argv(ProbeCommand::Compose, &compose, None, None)?;
            check_interrupt(interrupts)?;
            let composed = compose_config(&compose, bounds, run)?;
            check_interrupt(interrupts)?;
            check_probe_composed(&composed, &layout.codex_home())?;
            review::check_home(layout)?;
            review::check_outside_layers(system_dir)?;
            let command = codex_exec_argv(binary, bounds.cwd, CODEX_EFFORT, PROMPT);
            check_probe_argv(ProbeCommand::Exec, &command, Some(bounds.cwd), None)?;
            check_interrupt(interrupts)?;
            let made = run(&command, bounds, None)?;
            check_interrupt(interrupts)?;
            reading = if made.exit_code == Some(0) && !made.timed_out {
                usage::read_codex_home(&layout.codex_home(), usage::CODEX_FILES_SCANNED)?
            } else {
                Vec::new()
            };
            made
        }
    };
    Ok(finish(provider.name(), made, reading, bounds.timeout))
}

struct ProbeCleanup<'a> {
    layout: Option<&'a JobLayout>,
    operator_home: &'a Path,
    place: &'static review::CredentialPlace,
    captured: Option<String>,
}

impl ProbeCleanup<'_> {
    fn finish(&mut self) -> review::Result<(Option<&'static str>, Vec<String>)> {
        let Some(layout) = self.layout.take() else {
            return Ok((None, Vec::new()));
        };
        let copy = self.captured.as_deref().map(|digest| {
            review::copy_back_credentials(layout, self.operator_home, digest, self.place)
        });
        let removal = runtime::remove_tree(&layout.runtime_root, layout.rel(&[]), &[]);

        let mut failures = Vec::new();
        let credentials = match copy.transpose() {
            Ok(copied) => copied.map(review::CopyBack::as_str),
            Err(ReviewError::Raised(error)) => {
                failures.push(error.to_string());
                Some("error")
            }
            Err(error @ ReviewError::Interrupted) => return Err(error),
        };
        if let Err(error) = removal {
            failures.push(error.to_string());
        }
        Ok((credentials, failures))
    }
}

impl Drop for ProbeCleanup<'_> {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn probe(
    provider: Provider,
    selected: &ProviderOptions<'_>,
    options: &Refresh<'_>,
    interrupts: &Interrupts,
    run: &mut Runner<'_>,
    suffix: &str,
) -> review::Result<ProbeResult> {
    let name = provider.name();
    let job_id = format!("{name}-{suffix}");
    let layout = JobLayout {
        area: AREA,
        ..JobLayout::new(&py_normalize(options.runtime_root), &job_id)
    };
    let binary = match review::resolve_binary(selected.binary) {
        Ok(binary) => binary,
        Err(ReviewError::Raised(Raised::Refusal(error)))
            if error.kind == ErrorKind::ReviewLaunchRefusedError =>
        {
            return Ok(ProbeResult::new(name, "not_found", Some(error.to_string())));
        }
        Err(error) => return Err(error),
    };
    check_interrupt(interrupts)?;
    let mut cleanup = ProbeCleanup {
        layout: Some(&layout),
        operator_home: selected.home,
        place: provider.credentials(),
        captured: None,
    };
    let launched = (|| {
        let digest = match provider {
            Provider::Codex => review::build_home(&layout, selected.home)?,
            Provider::Claude => review::build_claude_home(&layout, selected.home)?,
        };
        cleanup.captured = Some(digest);
        check_interrupt(interrupts)?;
        let tree = layout.tree();
        mkdir_parents_exist_ok(&tree)?;
        let inherited = std::env::vars_os().collect();
        let env: Environment = match provider {
            Provider::Codex => {
                review::child_environment(&layout, &binary, OsStr::new(&job_id), &inherited)
            }
            Provider::Claude => review::claude_environment(&layout, &binary, &job_id, &inherited),
        };
        let bounds = Bounds {
            cwd: &tree,
            env: &env,
            timeout: options.timeout,
            stdin_text: None,
        };
        launch(
            provider,
            &layout,
            &binary,
            selected.system_dir,
            &bounds,
            interrupts,
            run,
        )
    })();

    let (credentials, failures) = cleanup.finish()?;
    let mut result = match launched {
        Err(ReviewError::Raised(Raised::Refusal(error)))
            if error.kind == ErrorKind::ReviewLaunchRefusedError =>
        {
            ProbeResult::new(name, "failed", Some(error.to_string()))
        }
        Err(ReviewError::Raised(error)) if error.is_a("OSError") => ProbeResult::new(
            name,
            "failed",
            Some(format!("the probe could not run: {error}")),
        ),
        other => other?,
    };
    result.credentials = credentials;
    if result.outcome == "ok" && !failures.is_empty() {
        result.detail = Some(failures.join("; "));
    }
    Ok(result)
}

/// Remove layouts older than the grace period in name order.
pub fn sweep_stale(
    root: &Path,
    now: Option<f64>,
    interrupts: &Interrupts,
) -> review::Result<Vec<OsString>> {
    let now = now.unwrap_or_else(|| match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_secs_f64(),
        Err(error) => -error.duration().as_secs_f64(),
    });
    let area = root.join(AREA);
    let mut removed = Vec::new();
    check_interrupt(interrupts)?;
    let Ok(mut entries) = scandir_names(&area) else {
        return Ok(removed);
    };
    entries.sort_by_cached_key(|name| str_units(name.as_encoded_bytes()));
    for entry in entries {
        check_interrupt(interrupts)?;
        let Ok(stat) = fs::symlink_metadata(area.join(&entry)) else {
            continue;
        };
        let mtime = stat.mtime() as f64 + stat.mtime_nsec() as f64 / 1e9;
        if now - mtime > STALE_SECONDS {
            runtime::remove_tree(root, Path::new(AREA).join(&entry), &[])?;
            removed.push(entry);
        }
    }
    Ok(removed)
}

/// Probe the providers with the bounded runner and merge each successful result.
pub fn refresh(
    providers: &[&str],
    options: &Refresh<'_>,
    interrupts: &Interrupts,
) -> review::Result<Vec<ProbeResult>> {
    refresh_with(
        providers,
        options,
        interrupts,
        &mut |command, bounds, accepts| run_probe(command, bounds, accepts, interrupts),
    )
}

pub(crate) fn run_probe(
    command: &[OsString],
    bounds: &Bounds<'_>,
    accepts: Option<Accepts<'_>>,
    interrupts: &Interrupts,
) -> review::Result<RunResult> {
    match accepts {
        Some(accepts) => review::run_conversation(command, bounds, accepts, interrupts),
        None => review::run_bounded(command, bounds, None, interrupts),
    }
}

/// Refresh with a supplied runner.
pub fn refresh_with(
    providers: &[&str],
    options: &Refresh<'_>,
    interrupts: &Interrupts,
    run: &mut Runner<'_>,
) -> review::Result<Vec<ProbeResult>> {
    refresh_with_ids(providers, options, interrupts, run, || {
        Ok(runtime::random_hex(6)?)
    })
}

pub(crate) fn refresh_with_ids(
    providers: &[&str],
    options: &Refresh<'_>,
    interrupts: &Interrupts,
    run: &mut Runner<'_>,
    mut suffix: impl FnMut() -> review::Result<String>,
) -> review::Result<Vec<ProbeResult>> {
    sweep_stale(options.runtime_root, options.now, interrupts)?;
    let mut results: Vec<ProbeResult> = Vec::new();
    for &provider in providers {
        check_interrupt(interrupts)?;
        let (kind, selected) = match provider {
            usage::PROVIDER_CODEX => (Provider::Codex, &options.codex),
            usage::PROVIDER_CLAUDE => (Provider::Claude, &options.claude),
            _ => {
                return Err(WorkflowError::builtin(
                    "ValueError",
                    format!("no usage probe for {}", py_repr_str(provider)),
                )
                .into())
            }
        };
        let result = probe(kind, selected, options, interrupts, run, &suffix()?)?;
        check_interrupt(interrupts)?;
        if result.outcome == "ok" {
            usage::record_reading(options.runtime_root, &result.readings)?;
        }
        if let Some(old) = results
            .iter_mut()
            .find(|old| old.provider == result.provider)
        {
            *old = result;
        } else {
            results.push(result);
        }
    }
    check_interrupt(interrupts)?;
    Ok(results)
}
