//! The commands `verify-claude` and `verify-codex` of `controller/cli.py`, without their arguments:
//! each probes the build that a launch would run and records its digest only when every probe held.

use std::cell::RefCell;
use std::fmt::Display;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use workflow_core::clock::Clock;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{oserror, path_text, py_join, py_normalize, py_realpath};
use workflow_platform::process::Interrupts;

use crate::claude_build::{self, Verification};
use crate::codex_build;
use crate::codex_sandbox::{self as cs, StandIns};
use crate::codex_verify;
use crate::errors::{ControllerError, ErrorKind};
use crate::functional_review::{self as fr, ReviewError};
use crate::gitrepo::subprocess::environ;
use crate::gitrepo::Environment;
use crate::review::{self, resolve_binary, SYSTEM_LAYER_DIR, SYSTEM_PATH};
use crate::runtime::{self, evidence, Raised};
use crate::value::Value;

/// The options of both commands.
#[derive(Clone, Copy)]
pub struct Options<'a> {
    /// `--claude-binary` or `--codex-binary`; without it, or empty, the one on `PATH`.
    pub binary: Option<&'a str>,
    /// `--force`: probe a build that is already admitted.
    pub force: bool,
    pub runtime_root: &'a Path,
    pub controller_version: &'a str,
    pub clock: &'a dyn Clock,
}

/// Runs the probes of `verify-claude`: [`probe_claude`], but in a test.
pub type ProbeClaude<'a> = &'a dyn Fn(&Path) -> Result<Verification, claude_build::VerifyError>;

/// Runs the probes of `verify-codex`, which may have notes: [`probe_codex`], but in a test.
pub type ProbeCodex<'a> =
    &'a dyn Fn(&Path, &dyn Fn(&str)) -> Result<Verification, codex_verify::VerifyError>;

/// Why a command failed. Nothing is recorded then.
#[derive(Clone, Debug)]
pub enum CommandError {
    Claude(claude_build::BuildNotVerified),
    Codex(codex_verify::BuildNotVerified),
    /// Another refusal, any other exception, or Ctrl-C.
    Other(ReviewError),
}

impl CommandError {
    /// The message of a refusal of the Controller, which the program shows as one line and answers
    /// with the exit code of a refusal; nothing for another exception and for a Ctrl-C.
    pub fn refusal(&self) -> Option<&str> {
        match self {
            Self::Claude(refusal) => Some(&refusal.message),
            Self::Codex(refusal) => Some(&refusal.message),
            Self::Other(ReviewError::Refused(refusal)) => Some(&refusal.message),
            Self::Other(ReviewError::Raised(Raised::Refusal(error))) => Some(&error.message),
            Self::Other(_) => None,
        }
    }
}

impl<E: Into<ReviewError>> From<E> for CommandError {
    fn from(error: E) -> Self {
        Self::Other(error.into())
    }
}

impl From<claude_build::VerifyError> for CommandError {
    fn from(error: claude_build::VerifyError) -> Self {
        match error {
            claude_build::VerifyError::NotVerified(refusal) => Self::Claude(refusal),
            claude_build::VerifyError::Other(error) => Self::Other(error),
        }
    }
}

impl From<codex_verify::VerifyError> for CommandError {
    fn from(error: codex_verify::VerifyError) -> Self {
        match error {
            codex_verify::VerifyError::NotVerified(refusal) => Self::Codex(refusal),
            codex_verify::VerifyError::Other(error) => Self::Other(error),
        }
    }
}

type Result<T, E = CommandError> = std::result::Result<T, E>;

/// The output. A line that cannot be written stops no probe and no record: the first error is raised
/// at the end of a command that did not fail otherwise.
struct Printer<'a> {
    out: RefCell<&'a mut dyn Write>,
    failed: RefCell<Option<io::Error>>,
}

impl<'a> Printer<'a> {
    fn new(out: &'a mut dyn Write) -> Self {
        Printer {
            out: RefCell::new(out),
            failed: RefCell::new(None),
        }
    }

    fn line(&self, line: impl Display) {
        if let Err(error) = writeln!(self.out.borrow_mut(), "{line}") {
            self.failed.borrow_mut().get_or_insert(error);
        }
    }

    fn finish(self) -> Result<()> {
        let flushed = self.out.into_inner().flush();
        let failed = self.failed.into_inner().or(flushed.err());
        failed.map_or(Ok(()), |error| Err(oserror(&error, None, None).into()))
    }
}

fn refused(command: &str, message: String) -> CommandError {
    let raised_by = Value::Str(format!("cli.{command}"));
    ControllerError::new(ErrorKind::ControllerError, message)
        .with_evidence(evidence(vec![("raised_by", raised_by)]))
        .into()
}

/// The program on `PATH`, which a launch runs; `None` when there is none.
fn on_path(name: &str) -> review::Result<Option<PathBuf>> {
    match resolve_binary(name) {
        Ok(path) => Ok(Some(path)),
        Err(review::ReviewError::Raised(Raised::Refusal(_))) => Ok(None),
        Err(other) => Err(other),
    }
}

/// The function that records a build, and the name of the record.
type Recorder = (
    fn(&Path, &str, Vec<(String, Value)>) -> Result<PathBuf, Raised>,
    &'static str,
);

/// Prints the outcome of the probes and records the build with `record`.
fn record(
    options: &Options,
    command: &str,
    verified: &Verification,
    (record, name): Recorder,
    printer: &Printer,
) -> Result<()> {
    printer.line(format_args!("version: {}", verified.version));
    for probe in &verified.probes {
        printer.line(probe.line());
    }
    let stamp = options.clock.utc_now_stamp().replace('Z', "+00:00");
    let version = options.controller_version.to_owned();
    let entry = evidence(vec![
        ("version", Value::Str(verified.version.clone())),
        ("verified_at", Value::Str(stamp)),
        ("controller_version", Value::Str(version)),
        ("probes", Value::Dict(verified.probe_results())),
    ]);
    record(options.runtime_root, &verified.digest, entry).map_err(|error| {
        if !error.is_a("OSError") {
            return error.into();
        }
        let message = format!("the build held every probe but was not recorded: {error}");
        refused(command, message)
    })?;
    let file = path_text(&py_join(options.runtime_root, Path::new(name)));
    printer.line(format_args!("recorded: {} in {file}", verified.digest));
    Ok(())
}

/// `verify-claude`. A build of `built_in`, which are pairs of a version and a digest
/// ([`fr::VERIFIED_NATIVE_BUILDS`]), or of the record is not probed again without `force`.
pub fn verify_claude(
    options: &Options,
    built_in: &[(&str, &str)],
    probe: ProbeClaude,
    out: &mut dyn Write,
) -> Result<()> {
    const COMMAND: &str = "cmd_verify_claude";
    let printer = Printer::new(out);
    let name = review::CLAUDE.default_binary;
    let (binary, on_path) = match options.binary.filter(|named| !named.is_empty()) {
        Some(named) => (resolve_binary(named)?, on_path(name)?),
        None => {
            let binary = resolve_binary(name)?;
            (binary.clone(), Some(binary))
        }
    };
    let real = py_realpath(&binary)?;
    let shown = path_text(&real);
    let Some(digest) = claude_build::file_digest(&real)? else {
        return Err(refused(COMMAND, format!("{shown} cannot be read")));
    };
    printer.line(format_args!("claude: {shown}"));
    printer.line(format_args!("digest: {digest}"));
    match on_path.map(|path| py_realpath(&path)).transpose()? {
        None => printer.line(
            "note: a launch finds no claude on PATH, so functional review cannot start until a claude is on PATH \
             (for example by linking the verified build there)",
        ),
        Some(launched) if launched != real => printer.line(format_args!(
            "note: a launch runs {} (claude on PATH), which stays unadmitted until it is verified or PATH is changed",
            path_text(&launched)
        )),
        Some(_) => {}
    }
    let (recorded, note) = claude_build::read_verified(options.runtime_root)?;
    if let Some(note) = note {
        printer.line(format_args!("note: {note}"));
    }
    if !options.force {
        let built_in = built_in.iter().find(|(_, known)| *known == digest);
        let recorded = recorded.iter().find(|(known, _)| *known == digest);
        let admitted = match (built_in, recorded) {
            (Some((version, _)), _) => Some(((*version).to_owned(), "built in")),
            (None, Some((_, entry))) => {
                let version = entry.get("version").map(Value::py_str).transpose()?;
                Some((version.unwrap_or("unknown".to_owned()), "recorded"))
            }
            (None, None) => None,
        };
        if let Some((version, place)) = admitted {
            printer.line(format_args!(
                "already admitted: version {version} ({place}); not probed (--force probes again)"
            ));
            return printer.finish();
        }
    }
    printer.line(
        "probing: up to two short model turns at low effort, using your Claude credentials (the usage budget is not \
         consulted)",
    );
    let verified = probe(&real)?;
    let place: Recorder = (claude_build::record_verified, claude_build::RECORD_NAME);
    record(options, COMMAND, &verified, place, &printer)?;
    printer.finish()
}

/// `verify-codex`. A build that is already verified is not probed again without `force`.
pub fn verify_codex(options: &Options, probe: ProbeCodex, out: &mut dyn Write) -> Result<()> {
    const COMMAND: &str = "cmd_verify_codex";
    let printer = Printer::new(out);
    let name = review::CODEX.default_binary;
    let named = options.binary.filter(|named| !named.is_empty());
    let binary = resolve_binary(named.unwrap_or(name)).map_err(|error| match error {
        review::ReviewError::Raised(Raised::Refusal(error)) => {
            refused(COMMAND, format!("host: {}", error.message))
        }
        other => ReviewError::from(other).into(),
    })?;
    let on_path = on_path(name)?;
    let shown = path_text(&binary);
    printer.line(format_args!("codex: {shown}"));
    let status = codex_build::is_verified(options.runtime_root, &binary, SYSTEM_PATH)?;
    let is_verified = status.ok();
    let reason = status.reason.unwrap_or_default();
    let Some(digest) = status.digest else {
        let message = format!("identity: {shown} cannot be bound to a digest ({reason})");
        return Err(refused(COMMAND, message));
    };
    printer.line(format_args!("digest: {digest}"));
    match on_path {
        None => printer.line(
            "note: a launch finds no codex on PATH (for example link the verified build there)",
        ),
        Some(launched) if launched != binary => printer.line(format_args!(
            "note: a launch runs {} (codex on PATH), which stays unverified until it is verified or PATH is changed",
            path_text(&launched)
        )),
        Some(_) => {}
    }
    if is_verified && !options.force {
        printer.line(format_args!(
            "already verified: {digest}; not probed (--force probes again)"
        ));
        return printer.finish();
    }
    if reason.contains("ignored") {
        printer.line(format_args!("note: {reason}"));
    }
    printer.line(
        "probing: the modelless sandbox probe, then one short model turn using your Codex credentials (the usage \
         budget is not consulted)",
    );
    let report = |note: &str| printer.line(format_args!("note: {note}"));
    let verified = probe(&binary, &report).map_err(|error| match error {
        codex_verify::VerifyError::Other(ReviewError::Raised(error)) if error.is_a("OSError") => {
            let message = format!("host: the verification could not run: {error}");
            refused(COMMAND, message)
        }
        other => other.into(),
    })?;
    let place: Recorder = (codex_build::record_verified, codex_build::RECORD_NAME);
    record(options, COMMAND, &verified, place, &printer)?;
    printer.finish()
}

/// The folder that `variable` names, else `name` in the home of the user.
fn home_of(env: &Environment, variable: &str, name: &str) -> Result<PathBuf, WorkflowError> {
    let named = env.get(std::ffi::OsStr::new(variable));
    match named.filter(|named| !named.is_empty()) {
        Some(named) => Ok(py_normalize(Path::new(named))),
        None => Ok(runtime::home()?.join(name)),
    }
}

/// The Claude home of the operator, whose credentials the probes use.
pub fn claude_home(env: &Environment) -> Result<PathBuf, WorkflowError> {
    home_of(env, "CLAUDE_CONFIG_DIR", ".claude")
}

/// The Codex home of the operator.
pub fn codex_home(env: &Environment) -> Result<PathBuf, WorkflowError> {
    home_of(env, "CODEX_HOME", ".codex")
}

/// Runs every probe of [`claude_build::verify_build`] on `binary`, with turns of a model.
pub fn probe_claude(
    binary: &Path,
    runtime_root: &Path,
    operator_home: &Path,
    interrupts: &Interrupts,
) -> Result<Verification, claude_build::VerifyError> {
    let plan = claude_build::Verify {
        runtime_root,
        operator_home,
        account_file: &runtime::home()?.join(".claude.json"),
        tmp_roots: &fr::short_tmp_roots(),
        model: claude_build::PROBE_MODEL,
        effort: claude_build::PROBE_EFFORT,
        timeout_seconds: claude_build::PROBE_TIMEOUT_SECONDS,
        probes: None,
        host: fr::Host {
            which: &fr::which,
            python: &fr::host_python,
            run: &|argv| fr::run_check(argv, interrupts),
        },
        claude: claude_build::Claude {
            version: &|binary| review::claude_version(binary, interrupts),
            make_home: &|job, home| review::make_build_home(&job, home),
            launch: &|launch| review::launch_build(launch, interrupts),
        },
    };
    claude_build::verify_build(binary, &plan, interrupts)
}

/// Runs both probes of [`codex_verify::verify_build`] on `binary`, one with a turn of a model.
pub fn probe_codex(
    binary: &Path,
    runtime_root: &Path,
    operator_home: &Path,
    stand_ins: StandIns,
    report: &dyn Fn(&str),
    interrupts: &Interrupts,
) -> Result<Verification, codex_verify::VerifyError> {
    let plan = codex_verify::Verify {
        runtime_root,
        operator_home,
        tmp_roots: &fr::short_tmp_roots(),
        probes: None,
        which: &fr::which,
        run: &cs::listing_run(interrupts),
        report,
        stand_ins,
        environment: &environ(),
        real_home: None,
        exec_timeout: codex_verify::EXEC_TIMEOUT,
        system_dirs: &cs::SYSTEM_READ_DIRS,
        system_dir: Path::new(SYSTEM_LAYER_DIR),
    };
    codex_verify::verify_build(binary, &plan, interrupts)
}
