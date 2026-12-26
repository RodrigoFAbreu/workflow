//! The command lines of Codex, each made in one place and checked before its launch.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use workflow_core::pyfmt::os::py_normalize;
use workflow_core::pyfmt::py_repr_str;

use super::policy::{DEFAULT_EFFORT, DEFAULT_MODEL, DISABLED_FEATURES, SERVICE_TIER};
use super::{refuse, Result, ReviewError};
use crate::runtime::{path_repr, raw_text};
use crate::value::{dumps, Value};

/// What Codex is started for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The review.
    Exec,
    Features,
    Mcp,
    /// Composes the configuration of the review.
    AppServer,
}

impl Kind {
    pub const fn name(self) -> &'static str {
        match self {
            Kind::Exec => "exec",
            Kind::Features => "features",
            Kind::Mcp => "mcp",
            Kind::AppServer => "app-server",
        }
    }

    /// The flags that this command may have. The two lists refuse `--strict-config`.
    pub const fn flags(self) -> &'static [&'static str] {
        match self {
            Kind::Exec => &[
                "-c",
                "--disable",
                "--strict-config",
                "--ignore-rules",
                "-C",
                "-s",
                "-m",
                "-o",
                "--color",
            ],
            Kind::Features | Kind::Mcp => &["-c", "--disable"],
            Kind::AppServer => &["-c", "--disable", "--strict-config", "--listen"],
        }
    }
}

/// What a command line is made for and checked against.
#[derive(Clone, Copy, Debug)]
pub struct Launch<'a> {
    pub model: &'a str,
    pub effort: &'a str,
    /// The copy of the worktree.
    pub tree: Option<&'a Path>,
    pub tmpdir: Option<&'a Path>,
    /// The file that the verdict is written to.
    pub verdict: Option<&'a Path>,
}

impl Default for Launch<'_> {
    fn default() -> Self {
        Launch {
            model: DEFAULT_MODEL,
            effort: DEFAULT_EFFORT,
            tree: None,
            tmpdir: None,
            verdict: None,
        }
    }
}

/// `json.dumps(str(path))`: a byte that is not UTF-8 is a lone surrogate there.
pub(super) fn json_path(path: &Path) -> Result<String> {
    let path = py_normalize(path);
    let mut text = String::from("\"");
    for chunk in path.as_os_str().as_bytes().utf8_chunks() {
        let valid = dumps(&Value::Str(chunk.valid().to_owned()))?;
        text.push_str(&valid[1..valid.len() - 1]);
        for byte in chunk.invalid() {
            text.push_str(&format!("\\udc{byte:02x}"));
        }
    }
    text.push('"');
    Ok(text)
}

/// The value of each `-c` of a command of this kind, in order: `exec` and `app-server` have the same, so
/// that the configuration that is checked is the one of the review.
pub fn required_overrides(kind: Kind, launch: &Launch) -> Result<Vec<String>> {
    let mut overrides = [
        r#"model_provider="openai""#,
        "notify=[]",
        r#"web_search="disabled""#,
        r#"project_root_markers=[".git"]"#,
    ]
    .map(str::to_owned)
    .to_vec();
    if matches!(kind, Kind::Exec | Kind::AppServer) {
        let roots = launch
            .tmpdir
            .map(json_path)
            .transpose()?
            .unwrap_or_default();
        // The dotted form with a quoted path is refused by Codex.
        let projects = match launch.tree.map(json_path).transpose()? {
            Some(tree) => format!(r#"projects={{{tree}={{trust_level="untrusted"}}}}"#),
            None => "projects={}".to_owned(),
        };
        overrides.extend([
            format!(r#"model="{}""#, launch.model),
            format!(r#"model_reasoning_effort="{}""#, launch.effort),
            format!(r#"service_tier="{SERVICE_TIER}""#),
            r#"approval_policy="never""#.to_owned(),
            r#"sandbox_mode="workspace-write""#.to_owned(),
            "sandbox_workspace_write.network_access=false".to_owned(),
            "sandbox_workspace_write.exclude_slash_tmp=true".to_owned(),
            "sandbox_workspace_write.exclude_tmpdir_env_var=true".to_owned(),
            format!("sandbox_workspace_write.writable_roots=[{roots}]"),
            projects,
            "skills.bundled.enabled=false".to_owned(),
        ]);
    }
    Ok(overrides)
}

/// `str(path)`; Python writes an absent one as `None`.
fn path_argument(path: Option<&Path>) -> OsString {
    path.map_or_else(|| "None".into(), |path| py_normalize(path).into_os_string())
}

/// The command line of an invocation. `prompt` is for the review only; without it Codex reads its input.
pub fn argv(
    kind: Kind,
    binary: &Path,
    launch: &Launch,
    prompt: Option<&str>,
) -> Result<Vec<OsString>> {
    let mut argv = vec![py_normalize(binary).into_os_string(), kind.name().into()];
    if matches!(kind, Kind::Features | Kind::Mcp) {
        argv.push("list".into());
    }
    if kind.flags().contains(&"--strict-config") {
        argv.push("--strict-config".into());
    }
    for feature in DISABLED_FEATURES {
        argv.extend(["--disable".into(), feature.into()]);
    }
    for item in required_overrides(kind, launch)? {
        argv.extend(["-c".into(), item.into()]);
    }
    match kind {
        Kind::Exec => {
            argv.extend(["-s", "workspace-write", "-C"].map(OsString::from));
            argv.push(path_argument(launch.tree));
            argv.extend(["--ignore-rules", "--color", "never", "-o"].map(OsString::from));
            argv.push(path_argument(launch.verdict));
            argv.push(prompt.unwrap_or("-").into());
        }
        Kind::AppServer => argv.extend(["--listen", "stdio://"].map(OsString::from)),
        Kind::Features | Kind::Mcp => {}
    }
    Ok(argv)
}

/// Arguments that widen what a review may do, or change where its configuration comes from.
const BANNED: [&str; 9] = [
    "-p",
    "--profile",
    "--approve-for-me",
    "--dangerously-bypass-approvals-and-sandbox",
    "--dangerously-bypass-hook-trust",
    "--add-dir",
    "--oss",
    "--ephemeral",
    "--enable",
];

pub(crate) fn refused(message: impl Into<String>, entry: impl AsRef<OsStr>) -> ReviewError {
    let entry = raw_text(Path::new(entry.as_ref()));
    let evidence = vec![
        ("check", Value::Str("argv".into())),
        ("entry", Value::Str(entry)),
    ];
    refuse(message, evidence)
}

/// The arguments that follow each `flag`.
fn values<'a>(command: &'a [OsString], flag: &str) -> Vec<&'a OsStr> {
    let pairs = command.windows(2).filter(|pair| pair[0] == flag);
    pairs.map(|pair| pair[1].as_os_str()).collect()
}

/// The argument after `flag` when the flag is there once.
pub(crate) fn value_of<'a>(command: &'a [OsString], flag: &str) -> Option<&'a OsStr> {
    let count = command.iter().filter(|argument| *argument == flag).count();
    let value = values(command, flag).first().copied();
    value.filter(|_| count == 1)
}

/// The checks that every command line has: it turns off each disabled feature and no needed tool, it has
/// the `required` overrides and no other, and none of the `banned` arguments.
pub(crate) fn check_pins(
    command: &[OsString],
    required: impl FnOnce() -> Result<Vec<String>>,
    banned: &[&str],
) -> Result<()> {
    let disabled: HashSet<&OsStr> = values(command, "--disable").into_iter().collect();
    for feature in DISABLED_FEATURES {
        if !disabled.contains(OsStr::new(feature)) {
            let feature_shown = py_repr_str(feature);
            let message = format!("the command line does not disable the {feature_shown} feature");
            return Err(refused(message, feature));
        }
    }
    if disabled.contains(OsStr::new("code_mode_host")) {
        let message = "the command line disables the 'code_mode_host' tool";
        return Err(refused(message, "code_mode_host"));
    }
    let present = values(command, "-c");
    let required = required()?;
    for item in &required {
        if !present.iter().any(|found| *found == item.as_str()) {
            let shown = py_repr_str(item);
            let message = format!("the command line omits the pinned override {shown}");
            return Err(refused(message, item));
        }
    }
    for item in present {
        if !required.iter().any(|wanted| item == wanted.as_str()) {
            let shown = path_repr(item);
            let message = format!("the command line carries the unpinned override {shown}");
            return Err(refused(message, item));
        }
    }
    check_banned(command.get(1..).unwrap_or_default(), banned)
}

/// Refuses one of these arguments.
pub(crate) fn check_banned(arguments: &[OsString], banned: &[&str]) -> Result<()> {
    for argument in arguments {
        if banned.iter().any(|flag| argument == flag) {
            let message = format!("the command line carries {}", path_repr(argument));
            return Err(refused(message, argument));
        }
    }
    Ok(())
}

/// Refuses a command line that lacks something of what [`argv`] gives, that has an override which is not
/// one of them, so that no later one wins, or that has a banned argument.
pub fn check_argv(kind: Kind, command: &[OsString], launch: &Launch) -> Result<()> {
    check_pins(command, || required_overrides(kind, launch), &BANNED)?;
    let need = |holds: bool, message: &str, flag: &str| match holds {
        true => Ok(()),
        false => Err(refused(message, flag)),
    };
    let has = |flag: &str| command.iter().any(|argument| argument == flag);
    let is = |flag: &str, wanted: &str| value_of(command, flag) == Some(OsStr::new(wanted));
    let is_path = |flag: &str, wanted: Option<&Path>| {
        wanted.is_some_and(|path| value_of(command, flag) == Some(py_normalize(path).as_os_str()))
    };
    let strict = || {
        let message = "the command line omits --strict-config";
        need(has("--strict-config"), message, "--strict-config")
    };
    match kind {
        Kind::Exec => {
            need(
                is("-s", "workspace-write"),
                "the command line does not select the workspace-write sandbox",
                "-s",
            )?;
            strict()?;
            need(
                has("--ignore-rules"),
                "the command line omits --ignore-rules",
                "--ignore-rules",
            )?;
            need(
                is_path("-C", launch.tree),
                "the command line does not run in the review copy (-C)",
                "-C",
            )?;
            need(
                is_path("-o", launch.verdict),
                "the command line does not write the verdict to the job's file (-o)",
                "-o",
            )?;
            need(
                is("--color", "never"),
                "the command line does not pin --color never",
                "--color",
            )
        }
        Kind::AppServer => {
            strict()?;
            need(
                is("--listen", "stdio://"),
                "the command line does not listen on stdio",
                "--listen",
            )
        }
        Kind::Features | Kind::Mcp => {
            let message = format!("'{}' does not accept --strict-config", kind.name());
            need(!has("--strict-config"), &message, "--strict-config")
        }
    }
}
