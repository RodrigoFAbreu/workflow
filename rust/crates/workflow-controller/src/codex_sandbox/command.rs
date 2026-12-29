//! The environment and the command lines, each made in one place and checked before its
//! launch.

use std::ffi::{OsStr, OsString};
use std::path::Path;

use workflow_core::pyfmt::os::{path_text, py_normalize};

use super::{quoted_path, toml_string, Role, SandboxLayout};
use crate::anchor::OWNERSHIP_VAR;
use crate::gitrepo::Environment;
use crate::review::command::{check_banned, check_pins, refused, value_of};
use crate::review::{
    self, Result, DEFAULT_EFFORT, DEFAULT_MODEL, DISABLED_FEATURES, SERVICE_TIER, SYSTEM_PATH,
};
use crate::runtime::path_repr;

/// Arguments that no command line has: they widen what Codex may do, or choose another
/// sandbox than the profile.
pub const BANNED_FLAGS: [&str; 12] = [
    "-p",
    "--profile",
    "--approve-for-me",
    "--dangerously-bypass-approvals-and-sandbox",
    "--dangerously-bypass-hook-trust",
    "--add-dir",
    "--oss",
    "--ephemeral",
    "--enable",
    "-s",
    "--sandbox",
    "--full-auto",
];

/// The model that Codex is launched with, and its effort.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Launch<'a> {
    pub model: &'a str,
    pub effort: &'a str,
}

impl Default for Launch<'_> {
    fn default() -> Self {
        Launch {
            model: DEFAULT_MODEL,
            effort: DEFAULT_EFFORT,
        }
    }
}

/// The whole environment of Codex: that of a reviewer, with the scratch folder's `TMPDIR`.
pub fn child_environment<R: Role>(
    layout: &SandboxLayout<R>,
    binary: &Path,
    ownership_tag: &OsStr,
    inherited: &Environment,
) -> Environment {
    let mut env = review::child_environment(&layout.job, binary, ownership_tag, inherited);
    env.insert("TMPDIR".into(), layout.scratch_tmp().into());
    env
}

/// The whole environment of the commands in the sandbox. The stand-ins come first on the `PATH`. By the mark
/// of the job `resume` finds them.
pub fn command_environment<R: Role>(layout: &SandboxLayout<R>) -> Vec<(&'static str, OsString)> {
    let mut path = layout.bin().into_os_string();
    path.push(":");
    path.push(SYSTEM_PATH);
    let mut env = vec![
        ("PATH", path),
        ("HOME", layout.home().into()),
        ("TMPDIR", layout.scratch_tmp().into()),
        ("LANG", "C.UTF-8".into()),
        ("LC_ALL", "C.UTF-8".into()),
    ];
    env.extend(
        R::VARIABLES
            .iter()
            .map(|(name, value)| (*name, value.into())),
    );
    env.push((OWNERSHIP_VAR, layout.job.job_id.clone()));
    env
}

/// The overrides that give the commands [`command_environment`] and nothing inherited.
pub fn shell_policy_overrides<R: Role>(layout: &SandboxLayout<R>) -> Result<[String; 2]> {
    let mut items = Vec::new();
    for (name, value) in command_environment(layout) {
        items.push(format!("{name}={}", toml_string(&value)?));
    }
    Ok([
        r#"shell_environment_policy.inherit="none""#.to_owned(),
        format!("shell_environment_policy.set={{{}}}", items.join(", ")),
    ])
}

/// The value of each `-c` of a command line, in order.
pub fn required_overrides<R: Role>(
    layout: &SandboxLayout<R>,
    launch: &Launch,
) -> Result<Vec<String>> {
    let mut overrides = vec![
        r#"model_provider="openai""#.to_owned(),
        "notify=[]".to_owned(),
        r#"web_search="disabled""#.to_owned(),
        r#"project_root_markers=[".git"]"#.to_owned(),
        format!(r#"model="{}""#, launch.model),
        format!(r#"model_reasoning_effort="{}""#, launch.effort),
        format!(r#"service_tier="{SERVICE_TIER}""#),
        r#"approval_policy="never""#.to_owned(),
        format!(
            r#"projects={{{}={{trust_level="untrusted"}}}}"#,
            quoted_path(&layout.tree())?
        ),
        "skills.bundled.enabled=false".to_owned(),
        format!(r#"default_permissions="{}""#, R::NAME),
    ];
    overrides.extend(shell_policy_overrides(layout)?);
    Ok(overrides)
}

/// The start of a command line, with everything that is pinned.
fn pinned<R: Role>(
    layout: &SandboxLayout<R>,
    binary: &Path,
    command: &str,
    launch: &Launch,
) -> Result<Vec<OsString>> {
    let mut argv = vec![
        py_normalize(binary).into_os_string(),
        command.into(),
        "--strict-config".into(),
    ];
    for feature in DISABLED_FEATURES {
        argv.extend(["--disable".into(), feature.into()]);
    }
    for item in required_overrides(layout, launch)? {
        argv.extend(["-c".into(), item.into()]);
    }
    Ok(argv)
}

/// The command line of the job. Without a prompt Codex reads its input.
pub fn argv<R: Role>(
    layout: &SandboxLayout<R>,
    binary: &Path,
    launch: &Launch,
    prompt: Option<&OsStr>,
) -> Result<Vec<OsString>> {
    let mut argv = pinned(layout, binary, "exec", launch)?;
    argv.extend(["-C".into(), layout.tree().into_os_string()]);
    argv.extend(["--ignore-rules", "--color", "never", "-o"].map(OsString::from));
    argv.push(layout.output().into());
    argv.push(prompt.unwrap_or(OsStr::new("-")).to_owned());
    Ok(argv)
}

fn has(command: &[OsString], flag: &str) -> bool {
    command.iter().any(|argument| argument == flag)
}

/// Refuses another spelling of an argument that sets the configuration or the sandbox.
fn check_spellings(arguments: &[OsString]) -> Result<()> {
    const STARTS: [&[u8]; 4] = [b"--config=", b"--sandbox", b"--add-dir=", b"-c="];
    let sets = |argument: &&OsString| {
        let bytes = argument.as_encoded_bytes();
        bytes == b"--config" || STARTS.iter().any(|start| bytes.starts_with(start))
    };
    match arguments.iter().find(sets) {
        None => Ok(()),
        Some(argument) => {
            let shown = path_repr(argument);
            let message = format!("the command line carries the equivalent spelling {shown}");
            Err(refused(message, argument))
        }
    }
}

/// Refuses a command line that lacks something of what [`argv`] gives, that has another
/// override, that chooses a sandbox or that has a banned argument.
pub fn check_argv<R: Role>(
    command: &[OsString],
    layout: &SandboxLayout<R>,
    launch: &Launch,
) -> Result<()> {
    check_pins(
        command,
        || required_overrides(layout, launch),
        &BANNED_FLAGS,
    )?;
    // The last argument is the prompt.
    let end = command.len().saturating_sub(1);
    check_spellings(command.get(1..end).unwrap_or_default())?;
    for flag in ["--strict-config", "--ignore-rules"] {
        if !has(command, flag) {
            return Err(refused(format!("the command line omits {flag}"), flag));
        }
    }
    let pinned = [
        ("-C", layout.tree()),
        ("-o", layout.output()),
        ("--color", "never".into()),
    ];
    for (flag, expected) in pinned {
        if value_of(command, flag) != Some(expected.as_os_str()) {
            let shown = path_text(&expected);
            let message = format!("the command line does not pin {flag} {shown}");
            return Err(refused(message, flag));
        }
    }
    Ok(())
}

/// The command that composes the configuration of the job, with the pins of [`argv`]. So the values
/// that are checked are those that the job runs under.
pub fn compose_argv<R: Role>(
    layout: &SandboxLayout<R>,
    binary: &Path,
    launch: &Launch,
) -> Result<Vec<OsString>> {
    let mut argv = pinned(layout, binary, "app-server", launch)?;
    argv.extend(["--listen", "stdio://"].map(OsString::from));
    Ok(argv)
}

/// Refuses a composing command that is not the one of [`compose_argv`], and says what is wrong with it.
pub fn check_compose_argv<R: Role>(
    command: &[OsString],
    layout: &SandboxLayout<R>,
    launch: &Launch,
) -> Result<()> {
    let binary = match command {
        [binary, kind, _, ..] if kind == "app-server" => binary,
        _ => {
            let message = "the command line is not an app-server run";
            let entry = command.get(1).cloned().unwrap_or_default();
            return Err(refused(message, entry));
        }
    };
    check_pins(command, || required_overrides(layout, launch), &[])?;
    let arguments = &command[1..];
    let at_once = if R::ONE_BY_ONE { 1 } else { arguments.len() };
    for part in arguments.chunks(at_once) {
        check_banned(part, &BANNED_FLAGS)?;
        check_spellings(part)?;
    }
    if !has(command, "--strict-config") {
        let message = "the command line omits --strict-config";
        return Err(refused(message, "--strict-config"));
    }
    if value_of(command, "--listen") != Some(OsStr::new("stdio://")) {
        let message = "the command line does not listen on stdio";
        return Err(refused(message, "--listen"));
    }
    if command != compose_argv(layout, Path::new(binary), launch)? {
        let message = "the command line differs from the composing command the Controller builds";
        return Err(refused(message, "argv"));
    }
    Ok(())
}

/// The run of a shell command in the sandbox without a model.
pub fn sandbox_probe_argv<R: Role>(
    layout: &SandboxLayout<R>,
    binary: &Path,
    command: &OsStr,
) -> Result<Vec<OsString>> {
    let mut argv = vec![py_normalize(binary).into_os_string()];
    argv.extend(["sandbox", "-P", R::NAME, "-C"].map(OsString::from));
    argv.push(layout.tree().into());
    for item in shell_policy_overrides(layout)? {
        argv.extend(["-c".into(), item.into()]);
    }
    argv.extend(["--", "sh", "-c"].map(OsString::from));
    argv.push(command.to_owned());
    Ok(argv)
}
