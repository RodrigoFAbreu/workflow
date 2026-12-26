//! The Claude reviewer: its command line, environment and home, the checks around a run, and what
//! its stream says.

use std::cmp::Ordering;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::ops::py_sort_with;
use workflow_core::pyfmt::os::{
    mkdir_parents_exist_ok, oserror, path_text, py_exists, py_is_dir, py_join, py_normalize,
    py_parent, read_bytes, str_units,
};
use workflow_core::pyfmt::{py_repr_str, py_strip};

use super::attempt::{
    Attempt, AttemptContext, AttemptError, PaidRun, Reasoning, UsageReadingFailed,
};
use super::process::{run_bounded, Bounds, OnSpawn};
use super::{refuse, JobLayout, Result, CLAUDE_HOME_NAME};
use crate::functional_review::{result_event_text, SYSTEM_PATH};
use crate::gitrepo::Environment;
use crate::pynum::Num;
use crate::runtime::{self, evidence, path_repr, raw_text};
use crate::usage::{self, compare, ClaudeSource, Line};
use crate::usage_record::reasoning_tokens;
use crate::value::Value;
use crate::worker::OWNERSHIP_VAR;
use crate::worker_stream::session_telemetry;

/// The version that the constants below were taken from.
pub const CLAUDE_PINNED_VERSION: &str = "2.1.296 (Claude Code)";
pub const CLAUDE_DEFAULT_MODEL: &str = "claude-opus-5-5";
pub const CLAUDE_DEFAULT_EFFORT: &str = "high";
/// Checked here: the CLI ignores an effort that it does not know.
pub const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
/// All tools that the session gets.
pub const CLAUDE_TOOLS: [&str; 3] = ["Read", "Grep", "Glob"];
/// In the operator's Claude home and in the job's.
pub const CLAUDE_CREDENTIAL_FILE: &str = ".credentials.json";

pub const CLAUDE_FIXED_ENV: [(&str, &str); 6] = [
    ("LANG", "C.UTF-8"),
    ("LC_ALL", "C.UTF-8"),
    ("DISABLE_AUTOUPDATER", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
];

/// All that the job's Claude home may hold after a run.
pub const CLAUDE_STATE_ENTRIES: [&str; 8] = [
    CLAUDE_CREDENTIAL_FILE,
    ".claude.json",
    "backups",
    ".last-cleanup",
    "projects",
    "sessions",
    "session-env",
    "mcp-needs-auth-cache.json",
];
/// The entries that would configure a session.
pub const CLAUDE_STARTUP_LOADED: [&str; 12] = [
    "settings.json",
    "settings.local.json",
    "CLAUDE.md",
    "commands",
    "agents",
    "skills",
    "hooks",
    "plugins",
    "rules",
    ".mcp.json",
    "output-styles",
    "keybindings.json",
];

/// Managed policy applies to every session.
pub const CLAUDE_SYSTEM_LAYER_DIR: &str = "/etc/claude-code";
pub const CLAUDE_SYSTEM_LAYER_ENTRIES: [&str; 4] = [
    "managed-settings.json",
    "managed-settings.d",
    "managed-mcp.json",
    "CLAUDE.md",
];
/// What the job's `HOME` must not hold.
pub const CLAUDE_FORBIDDEN_HOME_ENTRIES: [&str; 3] = [".claude", ".claude.json", "CLAUDE.md"];

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// `str(path)`, for the evidence.
fn shown(path: &Path) -> Value {
    string(path_text(path))
}

/// Whether `model` is a full model id, as a session reports it.
pub(super) fn is_model_id(model: &str) -> bool {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
    model
        .strip_prefix("claude-")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(allowed))
}

/// The arguments that isolate every session from settings, MCP servers and earlier sessions.
pub(super) const ISOLATION: [&str; 10] = [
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
];

/// The only constructor of the reviewer's command line. The prompt comes on the standard input.
pub fn claude_argv(binary: &Path, model: &str, effort: &str) -> Result<Vec<OsString>> {
    if !CLAUDE_EFFORTS.contains(&effort) {
        return Err(refuse(
            format!(
                "reviewer.same_provider_effort {} is not one of {}",
                py_repr_str(effort),
                CLAUDE_EFFORTS.join(", ")
            ),
            vec![("check", string("effort")), ("entry", string(effort))],
        ));
    }
    if !is_model_id(model) {
        return Err(refuse(
            format!(
                "reviewer.same_provider_model {} is not a full Claude model id: it must begin \
                 'claude-' and hold only letters, digits, '.', '_' and '-' (an alias such as 'opus' \
                 is reported by Claude under another name, so the review would be refused at start)",
                py_repr_str(model)
            ),
            vec![("check", string("model")), ("entry", string(model))],
        ));
    }
    let tools = CLAUDE_TOOLS.join(",");
    let mut argv = vec![py_normalize(binary).into_os_string()];
    argv.extend(ISOLATION.map(OsString::from));
    argv.extend(
        [
            "--tools",
            &tools,
            "--permission-mode",
            "dontAsk",
            "--permission-prompts",
            "none",
            "--disable-slash-commands",
            "--model",
            model,
            "--effort",
            effort,
        ]
        .map(OsString::from),
    );
    Ok(argv)
}

/// Refuses a command line that is not exactly the one of [`claude_argv`], and names the first
/// element that differs.
pub fn check_claude_argv(command: &[OsString], model: &str, effort: &str) -> Result<()> {
    compare_argv(command, "Claude", |binary| {
        claude_argv(binary, model, effort)
    })
}

/// `what` names the command line in the refusal.
pub(super) fn compare_argv(
    command: &[OsString],
    what: &str,
    expected: impl FnOnce(&Path) -> Result<Vec<OsString>>,
) -> Result<()> {
    let binary = command.first().map_or(Path::new("claude"), Path::new);
    let expected = expected(binary)?;
    let differs = |message, entry: &OsStr| {
        let entry = string(raw_text(Path::new(entry)));
        Err(refuse(
            message,
            vec![("check", string("argv")), ("entry", entry)],
        ))
    };
    for (index, want) in expected.iter().enumerate() {
        let have = command.get(index);
        if have != Some(want) {
            let have = have.map_or("None".to_owned(), path_repr);
            let message = format!(
                "the {what} command line differs from the pinned one at element {index}: {have}, \
                 expected {}",
                path_repr(want)
            );
            return differs(message, want);
        }
    }
    if let Some(extra) = command.get(expected.len()) {
        let message = format!(
            "the {what} command line carries the extra element {}",
            path_repr(extra)
        );
        return differs(message, extra);
    }
    Ok(())
}

/// The whole environment of the reviewer. Its configuration home is the job's own. Of `inherited`,
/// our own environment, only the ownership tag is used: the job's comes behind it.
pub fn claude_environment(
    layout: &JobLayout,
    binary: &Path,
    ownership_tag: &str,
    inherited: &Environment,
) -> Environment {
    let own = |path: &Path| py_normalize(path).into_os_string();
    let home = layout.home();
    let below = |name: &str| own(&home.join(name));
    let mut path = py_parent(&py_normalize(binary)).into_os_string();
    path.push(":");
    path.push(SYSTEM_PATH);
    let mut tag = OsString::new();
    let outer = inherited.get(OsStr::new(OWNERSHIP_VAR));
    if let Some(outer) = outer.filter(|outer| !outer.is_empty()) {
        tag.push(outer);
        tag.push(":");
    }
    tag.push(ownership_tag);
    let own_folders = [
        ("PATH", path),
        ("HOME", own(&home)),
        ("TMPDIR", own(&layout.tmp())),
        ("CLAUDE_CONFIG_DIR", own(&layout.claude_home())),
        ("XDG_CONFIG_HOME", below(".config")),
        ("XDG_STATE_HOME", below(".local/state")),
        ("XDG_CACHE_HOME", below(".cache")),
        ("GIT_CEILING_DIRECTORIES", own(&layout.base())),
        (OWNERSHIP_VAR, tag),
    ];
    let fixed = CLAUDE_FIXED_ENV.map(|(name, value)| (name, value.into()));
    let variables = own_folders.into_iter().chain(fixed);
    variables
        .map(|(name, value)| (name.into(), value))
        .collect()
}

/// Makes the job's Claude home, with a private copy of the operator's credential file and nothing
/// else, and the folders of `HOME` and `TMPDIR`. Returns the digest of the credential file.
pub fn build_claude_home(layout: &JobLayout, operator_home: &Path) -> Result<String> {
    let source = py_join(operator_home, Path::new(CLAUDE_CREDENTIAL_FILE));
    let data = read_bytes(&source).map_err(|e| e.exception(&source));
    let data = data.map_err(|error| {
        if !error.is_a("OSError") {
            return error.into();
        }
        refuse(
            "the operator's Claude home has no credential file",
            vec![("check", string("credentials")), ("source", shown(&source))],
        )
    })?;
    let copy = layout.rel(&[CLAUDE_HOME_NAME, CLAUDE_CREDENTIAL_FILE]);
    runtime::write_private_bytes(&layout.runtime_root, copy, &data)?;
    let base = layout.base();
    for below in ["home/.config", "home/.local/state", "home/.cache", "tmp"] {
        mkdir_parents_exist_ok(&base.join(below))?;
    }
    // The session's message socket is in there.
    runtime::chmod(&py_normalize(&layout.tmp()), 0o700)?;
    Ok(sha256_hex(&data))
}

/// The names in a folder.
fn names_in(folder: &Path) -> Result<Vec<OsString>, WorkflowError> {
    let folder = py_normalize(folder);
    refuse_nul_path(&folder, Some("scandir"))?;
    let names = fs::read_dir(&folder)
        .and_then(|entries| entries.map(|entry| Ok(entry?.file_name())).collect());
    names.map_err(|e: io::Error| oserror(&e, Some(&folder), None))
}

/// Before every run: the job's Claude home holds only the credential file and the state that
/// Claude Code writes, and the job's `HOME` no layer of a user.
pub fn check_claude_home(layout: &JobLayout) -> Result<()> {
    let home = layout.claude_home();
    let refused = |message, key, value| {
        let facts = vec![("check", string("home")), (key, value)];
        Err(refuse(message, facts))
    };
    let mut names = match names_in(&home) {
        Ok(names) => names,
        Err(error) if error.is_a("OSError") => {
            let problem = error.message();
            let message = format!("the job's Claude home cannot be read: {problem}");
            return refused(message, "source", shown(&home));
        }
        Err(error) => return Err(error.into()),
    };
    names.sort_by_cached_key(|name| str_units(name.as_bytes()));
    for name in names {
        let is_in = |entries: &[&str]| entries.iter().any(|entry| name == *entry);
        let kind = if is_in(&CLAUDE_STARTUP_LOADED) {
            "startup-loaded"
        } else if !is_in(&CLAUDE_STATE_ENTRIES) {
            "unexpected"
        } else {
            continue;
        };
        let message = format!(
            "the job's Claude home holds the {kind} entry {}",
            path_repr(&name)
        );
        return refused(message, "entry", string(raw_text(Path::new(&name))));
    }
    for name in CLAUDE_FORBIDDEN_HOME_ENTRIES {
        if py_exists(&layout.home().join(name)) {
            let name_shown = py_repr_str(name);
            let message = format!("the job's HOME holds the user-level Claude entry {name_shown}");
            return refused(message, "entry", string(name));
        }
    }
    Ok(())
}

/// Every managed policy file must be absent or empty.
pub fn check_claude_outside_layers(system_dir: &Path) -> Result<()> {
    for name in CLAUDE_SYSTEM_LAYER_ENTRIES {
        let path = py_join(system_dir, Path::new(name));
        let present = if py_is_dir(&path) {
            names_in(&path).map(|names| !names.is_empty())
        } else {
            let content = read_bytes(&path).map_err(|e| e.exception(&path));
            let is_space = |byte: &u8| byte.is_ascii_whitespace() || *byte == 0x0b;
            content.map(|content| !content.iter().all(is_space))
        };
        let problem = match present {
            Ok(false) => continue,
            Ok(true) => "carries content".to_owned(),
            Err(error) if error.is_a("FileNotFoundError") => continue,
            Err(error) if error.is_a("OSError") => {
                format!("cannot be read: {}", error.message())
            }
            Err(error) => return Err(error.into()),
        };
        return Err(refuse(
            format!("the managed layer {} {problem}", path_text(&path)),
            vec![("check", string("layer")), ("source", shown(&path))],
        ));
    }
    Ok(())
}

/// What a run printed: the first `init` event, the last `result` event, and each
/// `rate_limit_info`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClaudeStream {
    pub init: Option<Value>,
    pub result: Option<Value>,
    pub rate_limits: Vec<Value>,
    /// The result event had a lone surrogate, which is U+FFFD now.
    result_is_repaired: bool,
    /// A line nests deeper than this port reads, so an event may be missing.
    skipped_a_nested_line: bool,
}

pub fn parse_claude_stream(stdout: &[u8]) -> ClaudeStream {
    let mut stream = ClaudeStream::default();
    for raw in stdout.split(|byte| matches!(byte, b'\r' | b'\n')) {
        let line = usage::read_line(raw);
        let is_repaired = matches!(line, Line::Repaired(_));
        let event = match line {
            Line::Json(event) | Line::Repaired(event) => event,
            Line::TooDeep => {
                stream.skipped_a_nested_line = true;
                continue;
            }
            Line::NotJson => continue,
        };
        let is = |key: &str, text: &str| matches!(event.get(key), Some(Value::Str(s)) if s == text);
        if is("type", "system") && is("subtype", "init") && stream.init.is_none() {
            stream.init = Some(event);
        } else if is("type", "result") {
            stream.result = Some(event);
            stream.result_is_repaired = is_repaired;
        } else if is("type", "rate_limit_event") {
            if let Some(info @ Value::Dict(_)) = event.get("rate_limit_info") {
                stream.rate_limits.push(info.clone());
            }
        }
    }
    stream
}

/// Refuses a session whose own `init` event shows more than the reviewer may have. The CLI does not
/// stop for that itself.
pub fn check_claude_init(init: &Value, model: &str, tools: &[&str]) -> Result<()> {
    let mut tools = tools.to_vec();
    tools.sort_unstable();
    let nothing = || Value::List(Vec::new());
    let wanted = [
        (
            "tools",
            Value::List(tools.into_iter().map(string).collect()),
        ),
        ("mcp_servers", nothing()),
        ("permissionMode", string("dontAsk")),
        ("skills", nothing()),
        ("slash_commands", nothing()),
        ("model", string(model)),
        ("memory_paths", Value::None),
    ];
    for (key, want) in wanted {
        let have = init.get(key).cloned().unwrap_or(Value::None);
        let have = match have {
            Value::List(items) if key == "tools" => Value::List(sorted(items)?),
            have => have,
        };
        if have != want {
            let message = format!(
                "Claude's init event reports {key} = {}, expected {}",
                have.py_repr()?,
                want.py_repr()?
            );
            let facts = vec![("check", string("init")), ("entry", string(key))];
            return Err(refuse(message, facts));
        }
    }
    Ok(())
}

/// `sorted(items)`
fn sorted(items: Vec<Value>) -> Result<Vec<Value>, WorkflowError> {
    let keyed = items.into_iter().map(|item| (item, ())).collect();
    let less = |a: &Value, b: &Value| compare(a, b, "<").map(|order| order == Some(Ordering::Less));
    let sorted = py_sort_with(keyed, &less)?;
    Ok(sorted.into_iter().map(|(item, ())| item).collect())
}

/// One run of the reviewer, with every check before it and after it.
pub fn claude_attempt(
    ctx: &AttemptContext,
    prompt: &str,
    on_spawn: Option<OnSpawn>,
) -> Result<Attempt, AttemptError> {
    check_claude_home(ctx.layout)?;
    check_claude_outside_layers(ctx.system_dir)?;
    let command = claude_argv(ctx.binary, ctx.model, ctx.effort)?;
    check_claude_argv(&command, ctx.model, ctx.effort)?;
    let run = ClaudeRun {
        command: &command,
        cwd: &ctx.layout.tree(),
        tools: &CLAUDE_TOOLS,
        keep_verdict: true,
    };
    claude_run(ctx, &run, prompt, on_spawn)
}

/// A command line that was checked, and how to run it.
#[derive(Clone, Copy, Debug)]
pub struct ClaudeRun<'a> {
    pub command: &'a [OsString],
    pub cwd: &'a Path,
    /// The tools that the session must report.
    pub tools: &'a [&'a str],
    /// Write the verdict to the job's `verdict.md`.
    pub keep_verdict: bool,
}

/// Runs the command and reads its stream. A session that shows more than it may have is refused.
pub fn claude_run(
    ctx: &AttemptContext,
    how: &ClaudeRun,
    prompt: &str,
    on_spawn: Option<OnSpawn>,
) -> Result<Attempt, AttemptError> {
    let bounds = Bounds {
        cwd: how.cwd,
        env: ctx.env,
        timeout: ctx.timeout,
        stdin_text: Some(prompt),
    };
    let run = run_bounded(how.command, &bounds, on_spawn, ctx.interrupts)?;
    let stream = parse_claude_stream(&run.stdout);
    let init_refusal = |message| {
        let facts = vec![("check", string("init")), ("entry", string("init"))];
        Err(refuse(message, facts))
    };
    let checked = match &stream.init {
        _ if stream.skipped_a_nested_line => init_refusal(
            "Claude's stream carries a line that nests too deeply, so its boundary cannot be checked",
        ),
        Some(init) => check_claude_init(init, ctx.model, how.tools),
        None if run.exit_code == Some(0) && !run.timed_out => init_refusal(
            "Claude's stream carries no init event, so its boundary cannot be checked",
        ),
        None => Ok(()),
    };
    if let Err(error) = checked {
        if !matches!(
            &error,
            super::ReviewError::Raised(runtime::Raised::Refusal(_))
        ) {
            return Err(error.into());
        }
        // The run was paid for, although its verdict is void.
        return Err(AttemptError {
            error,
            paid: Some(Box::new(PaidRun {
                figures: result_figures(stream.result.as_ref())?,
                reasoning: result_reasoning(stream.result.as_ref()),
            })),
        });
    }
    let result = stream.result.as_ref();
    let field = |key: &str| result.and_then(|result| result.get(key));
    let is_success = matches!(field("subtype"), Some(Value::Str(s)) if s == "success");
    let failed = field("is_error").is_some_and(Value::truthy) || !is_success;
    let verdict = match field("result") {
        Some(Value::Str(text)) if !failed && !run.timed_out => text.clone(),
        _ => String::new(),
    };
    let is_rejected =
        |info: &&Value| matches!(info.get("status"), Some(Value::Str(s)) if s == "rejected");
    let rejected = stream.rate_limits.iter().rfind(is_rejected);
    let too_many = field("api_error_status") == Some(&Value::int(429));
    let limit_error = result.is_some() && failed && (too_many || rejected.is_some());
    let limit_detail = match rejected {
        _ if !limit_error => None,
        Some(info) => {
            let shown = |key: &str| info.get(key).unwrap_or(&Value::None).py_str();
            let (kind, resets) = (shown("rateLimitType")?, shown("resetsAt")?);
            Some(format!("{kind}, resets at {resets}"))
        }
        None => Some("api_error_status 429".to_owned()),
    };
    if how.keep_verdict && !py_strip(&verdict).is_empty() {
        if stream.result_is_repaired && verdict.contains(char::REPLACEMENT_CHARACTER) {
            // Python cannot write a lone surrogate either.
            let message = "'utf-8' codec can't encode the verdict: surrogates not allowed";
            return Err(WorkflowError::builtin("UnicodeEncodeError", message).into());
        }
        let file = ctx.layout.rel(&["verdict.md"]);
        runtime::write_bytes(&ctx.layout.runtime_root, file, verdict.as_bytes())?;
    }
    let source = ClaudeSource::Bytes(&run.stdout);
    let (first, last) = usage::read_claude_stream_span(source, &Value::None)?;
    let failure = match result {
        Some(result) if failed => result_event_text(result)?,
        _ => String::new(),
    };
    Ok(Attempt {
        verdict,
        limit_error,
        limit_detail,
        subagents: Vec::new(),
        readings: Some(usage::ordered_windows(&last)),
        failure: Some(failure).filter(|text| !text.is_empty()),
        first_readings: Some(usage::ordered_windows(&first)),
        figures: result_figures(result)?,
        reasoning: result_reasoning(result),
        run,
    })
}

/// The reasoning tokens of a `result` event, for the usage record only.
pub fn result_reasoning(result: Option<&Value>) -> Reasoning {
    reasoning_with(result, reasoning_tokens)
}

fn reasoning_with(
    result: Option<&Value>,
    read: impl FnOnce(&[Value]) -> Result<Value, WorkflowError>,
) -> Reasoning {
    let Some(result @ Value::Dict(_)) = result else {
        return Ok(Value::None);
    };
    read(std::slice::from_ref(result)).map_err(|error| UsageReadingFailed {
        text: format!("{}: {}", error.class(), error.message()),
    })
}

/// The cost and the tokens of a `result` event, as `telemetry` reads them; `None` without one.
pub fn result_figures(result: Option<&Value>) -> Result<Option<Value>, WorkflowError> {
    let Some(result @ Value::Dict(_)) = result else {
        return Ok(None);
    };
    let block = session_telemetry([result])?;
    let of = |key: &str| block.get(key).cloned().unwrap_or(Value::None);
    Ok(Some(Value::Dict(evidence(vec![
        ("version", of("version")),
        ("results", Value::int(1)),
        ("cost_usd", of("cost_usd")),
        ("tokens", of("tokens")),
    ]))))
}

/// Adds the figures of one more attempt: each is a session of its own. A figure that one side lacks
/// is `None`.
pub fn add_figures(
    total: Option<Value>,
    figures: Option<&Value>,
) -> Result<Option<Value>, WorkflowError> {
    let Some(figures) = figures else {
        return Ok(total);
    };
    let Some(total) = total else {
        return Ok(Some(figures.clone()));
    };
    let plus = |a: Option<&Value>, b: Option<&Value>| {
        let numbers = a.and_then(Num::from_value).zip(b.and_then(Num::from_value));
        numbers.map_or(Ok(Value::None), |(a, b)| {
            Ok::<_, WorkflowError>(a.add(&b)?.into())
        })
    };
    let sum = |key: &str| plus(total.get(key), figures.get(key));
    let (before, new) = (total.get("tokens"), figures.get("tokens"));
    let keys = |tokens: Option<&Value>| match tokens {
        Some(Value::Dict(items)) => items.iter().map(|(key, _)| key.clone()).collect(),
        _ => Vec::new(),
    };
    let mut names = keys(before);
    for key in keys(new) {
        if !names.contains(&key) {
            names.push(key);
        }
    }
    let of = |tokens: Option<&Value>, key: &str| tokens.and_then(|t| t.get(key)).cloned();
    let tokens = names.into_iter().map(|key| {
        let sum = plus(of(before, &key).as_ref(), of(new, &key).as_ref())?;
        Ok((key, sum))
    });
    let tokens = tokens.collect::<Result<Vec<_>, WorkflowError>>()?;
    let version = figures.get("version").cloned().unwrap_or(Value::None);
    Ok(Some(Value::Dict(evidence(vec![
        ("version", version),
        ("results", sum("results")?),
        ("cost_usd", sum("cost_usd")?),
        ("tokens", Value::Dict(tokens)),
    ]))))
}

/// None: the readings of a Claude run come with its [`Attempt`].
pub fn claude_end_readings(_home: &Path) -> Vec<Value> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reasoning_extraction_failure_is_reported() {
        let result = Value::Dict(evidence(vec![("usage", Value::Dict(Vec::new()))]));
        let fail = |_: &[Value]| Err(WorkflowError::builtin("RuntimeError", "injected"));
        let text = "RuntimeError: injected".to_owned();
        assert_eq!(
            reasoning_with(Some(&result), fail),
            Err(UsageReadingFailed { text })
        );
        assert_eq!(result_reasoning(Some(&result)), Ok(Value::None));
        assert_eq!(reasoning_with(None, fail), Ok(Value::None));
    }
}
