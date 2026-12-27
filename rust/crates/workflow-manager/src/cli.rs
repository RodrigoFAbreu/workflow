//! `cli.py`: the command line. It reads the pins and the program's version from its caller.
//!
//! The commands that only read are here; [`write`] has those that change something and
//! [`cleanup`] and [`unattended`] have `retention-cleanup`. `package build` parses and is refused:
//! the Workflow repository's own release tool builds the packages (D-035).

mod cleanup;
mod failure;
mod io;
mod parser;
mod resolve;
mod unattended;
mod write;

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use workflow_core::errors::WorkflowError;
use workflow_core::pyargparse::{
    can_colorize_stdout, os_args, ArgValue, FormatEnv, Namespace, ParseError,
};
use workflow_core::pyfmt::os::{self, left_note};
use workflow_core::sys_access::{keep_exit_codes, keep_open_files, outlive_file_size_limit};
use workflow_platform::process::{end_unhandled, Interrupted, Interrupts};
use workflow_pyvalue::value::Value;

use crate::advice::{self, Args, Context};
use crate::compatibility::{
    build_report, data_files, data_findings, explicit_latest, holds_data, missing_templates,
    plan_destinations, read_repository, read_work_items, recorded_release, render_report,
    render_work_in_flight, update_paths, Destinations, OptionsFor, Refusal, Report, ReportInputs,
};
use crate::coverage::gather_metadata;
use crate::install::{self, InstallError, Origin, UpdatePlan};
use crate::installation::{is_managed, not_managed_text, Installation};
use crate::pyops::{self, truthy};
use crate::release::{version_key, Release, INSTALL_PROFILE_FULL};
use crate::retention::{self, Outcome};
use crate::retention_alert::{self as alert, Failure, ScriptState};
use crate::retention_alert_json;
use crate::retention_policy;
use crate::source::{
    local_release, not_a_version, stderr_lost, Deadline, Origin as VersionOrigin, Pins,
    SnapshotRelease, SourceError,
};
use crate::transport::UrlTransport;

use failure::{Raised, Result};
use io::Output;

/// `package build` is no part of this Manager (D-035).
const NO_PACKAGE_BUILD: &str = "error: this Manager does not build packages\n\
     next: build a release's package in the Workflow repository: \
     `python3 tools/release/release.py build --commit COMMIT --out OUT`";

/// Python's exit status when it cannot flush stdout at exit.
const UNWRITTEN_STATUS: u8 = 120;

const MANAGER_ROOT_DEPRECATION: &str =
    "workflow-manager: --manager-root is deprecated and will be removed in a later release. \
     Published releases need no option; use --release-dir <dir> for an unpackaged release.";

/// How an invocation ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Status(u8),
    /// The status that a finished report has told: a Ctrl-C does not replace it.
    Reported(u8),
    /// A Ctrl-C nothing handled.
    Interrupted,
}

/// The whole of a `main` after the launcher's start: `pins` are the releases this program
/// trusts and `version` is its own, `None` in a development build.
pub fn main_with(argv: Vec<OsString>, pins: &Pins, version: Option<&str>) -> ExitCode {
    if let Err(error) = keep_exit_codes() {
        io::error_line(&format!(
            "error: the end of other programs cannot be seen: {error}"
        ));
        return ExitCode::from(1);
    }
    let interrupts = match Interrupts::install() {
        Ok(interrupts) => interrupts,
        Err(error) => {
            io::error_line(&format!("error: {error}"));
            return ExitCode::from(1);
        }
    };
    if let Err(error) = keep_open_files() {
        io::error_line(&format!(
            "error: open files cannot be kept from other programs: {error}"
        ));
        return ExitCode::from(1);
    }
    if let Err(error) = outlive_file_size_limit() {
        io::error_line(&format!(
            "error: the signal of the limit on file sizes cannot be handled: {error}"
        ));
        return ExitCode::from(1);
    }
    match run(argv, pins, version, &interrupts) {
        Ending::Status(status) | Ending::Reported(status) => ExitCode::from(status),
        // Every snapshot is gone: `run` has returned.
        Ending::Interrupted => end_unhandled(),
    }
}

/// One invocation, without the process around it.
pub fn run(
    argv: Vec<OsString>,
    pins: &Pins,
    version: Option<&str>,
    interrupts: &Interrupts,
) -> Ending {
    let variables = ["XDG_STATE_HOME", "HOME"].map(std::env::var_os);
    let given: Vec<OsString> = argv
        .iter()
        .cloned()
        .chain(variables.into_iter().flatten())
        .collect();
    let mut output = Output::new(&given);
    let ending = invoke(&argv, pins, version, interrupts, &mut output);
    // A Ctrl-C that nothing saw still ends the run: it never becomes a success.
    let ending = match (ending, interrupts.check()) {
        (Ending::Reported(_), _) | (_, Ok(())) => ending,
        (_, Err(Interrupted)) => Ending::Interrupted,
    };
    if let Some(note) = left_note() {
        io::error_line(&format!("workflow-manager: {note}"));
    }
    let ending = match output.flush_failure() {
        Some(failure) if ending != Ending::Interrupted => {
            io::error_text(&failure);
            Ending::Status(UNWRITTEN_STATUS)
        }
        _ => ending,
    };
    match ending {
        Ending::Status(_) | Ending::Reported(_) if stderr_lost() => {
            Ending::Status(UNWRITTEN_STATUS)
        }
        _ => ending,
    }
}

/// `--version`, without the checkout Python can describe: a binary has none of its own.
fn version_text(version: Option<&str>) -> String {
    match version.filter(|v| !v.is_empty() && !v.contains(".dev")) {
        Some(version) => format!("workflow-manager {version}"),
        None => "workflow-manager development build".to_owned(),
    }
}

fn invoke(
    argv: &[OsString],
    pins: &Pins,
    version: Option<&str>,
    interrupts: &Interrupts,
    output: &mut Output,
) -> Ending {
    let env = FormatEnv::from_process();
    let text = version_text(version);
    let parser = parser::build_parser(move || text.clone(), can_colorize_stdout());
    let words: Vec<String> = argv.iter().map(|a| os_args::encode(a)).collect();
    let hint = |message: &str| hint(&words, message);
    let parsed = parser
        .parse_args_os(argv, &env)
        .map_err(|e| e.with_hint(hint));
    let namespace = match parsed {
        Ok(namespace) => namespace,
        Err(exit) => return leave(exit, output),
    };
    let options = Options::of(&namespace);
    if options.command == "doctor" && options.json && !options.retention {
        let message = "--json is only valid with --retention";
        return leave(parser.usage_error(message, &env).with_hint(hint), output);
    }
    if options.command == "package" && options.package_command != "verify" {
        io::error_line(NO_PACKAGE_BUILD);
        return Ending::Status(2);
    }
    crate::source::reset_logged_once();
    if options.args.manager_root.is_some() {
        if let Err(error) = io::note(MANAGER_ROOT_DEPRECATION) {
            io::error_line(&error.to_string());
            return Ending::Status(1);
        }
    }
    let transport = UrlTransport::new(crate::child_env::environ()).interrupted_by(interrupts);
    let cli = Cli {
        options,
        pins,
        version,
        interrupts,
        transport,
        release_dir_version: RefCell::new(Value::None),
    };
    let done = match cli.options.command.as_str() {
        "releases" => cli.releases(output),
        "status" => cli.status(output),
        "verify" => cli.verify(output),
        "doctor" => cli.doctor(output),
        "bootstrap" => cli.bootstrap(output),
        "update" => cli.update(output),
        "uninstall" => cli.uninstall(output),
        "adopt-retention-policy" => cli.adopt_retention_policy(output),
        "retention-cleanup" => {
            return match cli.retention_cleanup(output) {
                Ok(ending) => ending,
                Err(Raised::Interrupted) => Ending::Interrupted,
                Err(error) => cli.fail(error),
            }
        }
        _ => cli.package_verify(output),
    };
    match done {
        Ok(status) => Ending::Status(status),
        Err(Raised::Interrupted) => Ending::Interrupted,
        Err(error) => cli.fail(error),
    }
}

/// What a parser that exits writes.
fn leave(exit: ParseError, output: &mut Output) -> Ending {
    match exit {
        ParseError::Exit {
            status,
            stdout,
            stderr,
        } => {
            output.write(&stdout);
            io::error_text(&stderr);
            Ending::Status(status as u8)
        }
        ParseError::Raised(message) => {
            io::error_line(&message);
            Ending::Status(2)
        }
    }
}

/// `_Parser._hint`: the `next:` line of a usage error, or nothing.
fn hint(words: &[String], message: &str) -> String {
    const UNRECOGNIZED: &str = "unrecognized arguments: ";
    if message.starts_with("argument COMMAND: invalid choice:")
        || message.starts_with("the following arguments are required: COMMAND")
    {
        return format!("next: {}\n", advice::command_step());
    }
    let Some(extras) = message.strip_prefix(UNRECOGNIZED) else {
        return String::new();
    };
    let extras: Vec<String> = extras.split_whitespace().map(str::to_owned).collect();
    let misplaced = advice::misplaced_global_options(&extras);
    if misplaced.is_empty() {
        return String::new();
    }
    let step = advice::global_option_step(&misplaced, command_word(words));
    format!("next: {}\n", os_args::escaped(&step))
}

/// The first word that is a subcommand: not an option, and not the value of a global option.
fn command_word(words: &[String]) -> Option<&str> {
    const COMMANDS: [&str; 10] = [
        "releases",
        "status",
        "bootstrap",
        "update",
        "doctor",
        "verify",
        "uninstall",
        "adopt-retention-policy",
        "retention-cleanup",
        "package",
    ];
    let mut skip = false;
    for word in words {
        if skip {
            skip = false;
        } else if word == "--manager-root" || advice::GLOBAL_OPTIONS.iter().any(|(o, _)| o == word)
        {
            skip = true;
        } else if !word.starts_with('-') {
            return Some(word.as_str()).filter(|w| COMMANDS.contains(w));
        }
    }
    None
}

/// The parsed command line.
struct Options {
    command: String,
    /// What a `next:` line quotes.
    args: Args,
    pinned_only: bool,
    retention: bool,
    json: bool,
    force: bool,
    unattended: bool,
    /// `--confirm` of `adopt-retention-policy` and `retention-cleanup`.
    confirm: Option<String>,
    package_command: String,
    archive: PathBuf,
    sha256: Option<String>,
}

impl Options {
    fn of(namespace: &Namespace) -> Self {
        let text = |dest| match namespace.get(dest) {
            Some(ArgValue::Str(text) | ArgValue::Path(text)) => Some(text.clone()),
            _ => None,
        };
        let path = |dest| text(dest).map(|p| os::py_normalize(Path::new(&os_args::decode(&p))));
        let flag = |dest| matches!(namespace.get(dest), Some(ArgValue::Bool(true)));
        let command = text("command").unwrap_or_default();
        Options {
            args: Args {
                command: Some(command.clone()),
                target: path("target"),
                release_version: text("release_version"),
                release_source: text("release_source"),
                release_cache: text("release_cache"),
                release_dir: path("release_dir"),
                manager_root: path("manager_root"),
                profile: text("profile"),
                dry_run: flag("dry_run"),
            },
            command,
            pinned_only: flag("pinned_only"),
            retention: flag("retention"),
            json: flag("json"),
            force: flag("force"),
            unattended: flag("unattended"),
            confirm: text("confirm"),
            package_command: text("package_command").unwrap_or_default(),
            archive: path("archive").unwrap_or_default(),
            sha256: text("sha256"),
        }
    }
}

struct Cli<'a> {
    options: Options,
    pins: &'a Pins,
    version: Option<&'a str>,
    interrupts: &'a Interrupts,
    transport: UrlTransport<'a>,
    /// The `workflow_version` that `--release-dir` held.
    release_dir_version: RefCell<Value>,
}

impl Cli<'_> {
    fn args(&self) -> &Args {
        &self.options.args
    }

    /// The target of a command that has one.
    fn target(&self) -> &Path {
        self.args().target.as_deref().unwrap_or(Path::new("."))
    }

    fn shown_target(&self) -> String {
        os::path_text(self.target())
    }

    /// The record's `workflow_version`.
    fn recorded(&self) -> Result<Value> {
        Ok(Installation::read(self.target())?.workflow_version)
    }

    /// `_context`: the facts a `next:` line needs that the error and the arguments do not hold.
    fn context(&self, with_data: bool) -> Result<Context> {
        let cache_dir = self.cache_root().ok().map(|root| os::path_text(&root));
        let mut context = Context {
            args: self.args().clone(),
            release_dir_version: self.release_dir_version.borrow().clone(),
            cache_dir,
            ..Context::default()
        };
        let Some(target) = self.args().target.as_deref() else {
            return Ok(context);
        };
        // Best effort: a damaged record is the error itself.
        if is_managed(target) {
            if let Ok(record) = Installation::read(target) {
                context.installed_local = truthy(&record.source)
                    && record.source.get("kind") == Some(&Value::Str("local".to_owned()));
                context.installed_version = record.workflow_version;
                context.installed_recorded = true;
            }
        }
        context.holds_data = holds_data(target, self.interrupts)?;
        context.missing_templates = missing_templates(target);
        if with_data && context.holds_data {
            context.data_findings = data_findings(target, self.interrupts)?;
            context.data_files =
                data_files(target, &context.missing_templates, &context.data_findings);
        }
        Ok(context)
    }

    /// The cause on stderr, then the error's `next:` line when the table has one.
    fn print_error(&self, error: &Raised) -> Result<()> {
        io::error_line(&error.line());
        let failure = error.advice();
        let with_data = advice::needs_data(failure, self.args());
        let context = self.context(with_data)?;
        if let Some(step) = advice::next_step(failure, &context) {
            io::error_line(&format!("next: {step}"));
        }
        Ok(())
    }

    /// `main`'s `except` clauses.
    fn fail(&self, error: Raised) -> Ending {
        let Some(status) = error.status() else {
            io::error_line(&error.uncaught());
            return Ending::Status(1);
        };
        match self.print_error(&error) {
            Ok(()) => Ending::Status(status),
            Err(Raised::Interrupted) => Ending::Interrupted,
            Err(second) => {
                io::error_line(&second.uncaught());
                Ending::Status(1)
            }
        }
    }

    // ------------------------------------------------------------ releases

    fn releases(&self, output: &mut Output) -> Result<u8> {
        let cache = self.cache_without_source()?;
        let versions = self.pins.versions()?;
        for version in &versions {
            let Some(pin) = self.pins.get(version) else {
                continue;
            };
            let state = match cache.cached(&Value::Str(version.clone()))? {
                true => "cached",
                false => "not cached",
            };
            output.line(&format!(
                "{version}  {}  sha256 {}  [{state}]",
                pin.archive, pin.sha256
            ));
        }
        let candidates = self.alias_releases()?;
        for (version, folder) in &candidates {
            if self.pins.get(version).is_some() {
                continue;
            }
            let release = Release::new(folder)?;
            let tag = pyops::text(pyops::subscript(&release.upstream, "tag")?)?;
            let commit = pyops::text(pyops::subscript(&release.upstream, "commit")?)?;
            let commit: String = commit.chars().take(12).collect();
            let origin = pyops::text(pyops::subscript(&release.provenance, "origin")?)?;
            let profile = Value::Str(INSTALL_PROFILE_FULL.to_owned());
            output.line(&format!(
                "{}  (--manager-root, unpublished)  from {tag} ({commit})  [{origin}]  {} files",
                pyops::text(&release.version)?,
                release.installable(&profile)?.len()
            ));
        }
        let discovered = self.discovered_releases(&cache, output)?;
        if versions.is_empty() && candidates.is_empty() && discovered == 0 {
            io::note("workflow-manager: no Workflow release is published")?;
        }
        Ok(0)
    }

    /// Prints the published releases without a pin, when this run may install them.
    fn discovered_releases(
        &self,
        local: &crate::source::ReleaseCache,
        output: &mut Output,
    ) -> Result<usize> {
        if !self.discovering() || self.args().release_dir.is_some() {
            return Ok(0);
        }
        let mut cache = self.cache(None)?;
        cache.discover = true;
        debug_assert_eq!(cache.root, local.root);
        let Some(source) = cache.source.as_ref() else {
            return Ok(0);
        };
        let deadline = Deadline::default();
        self.interrupts.check()?;
        let listing = match source.listing(&self.pins.repository, &deadline) {
            Ok(listing) => listing,
            Err(error) if failure::unreachable(&error) => {
                io::note(&format!(
                    "workflow-manager: could not look for newer releases: {error}"
                ))?;
                None
            }
            Err(error) => return Err(error.into()),
        };
        let mut versions: Vec<String> = cache.known_local()?;
        if let Some(listing) = &listing {
            versions.extend(listing.versions.iter().cloned());
            for (version, why) in &listing.rejected {
                if self.pins.get(version).is_none() {
                    io::note(&format!(
                        "workflow-manager: skipping release {version}: {why}"
                    ))?;
                }
            }
        }
        versions.retain(|v| self.pins.get(v).is_none());
        let mut keyed = Vec::new();
        for version in versions {
            keyed.push((version_key(&version)?, version));
        }
        keyed.sort();
        keyed.dedup();
        let mut printed = 0;
        for (_, version) in keyed {
            self.interrupts.check()?;
            let found = (|| -> std::result::Result<_, SourceError> {
                if cache.cached(&Value::Str(version.clone()))? {
                    if let Some(pin) = cache.local_pin(&version) {
                        return Ok((pin, "cached"));
                    }
                }
                Ok((source.inspect(&version, Some(&deadline))?.pin, "not cached"))
            })();
            let (pin, state) = match found {
                Ok(found) => found,
                Err(error) if failure::unreachable(&error) || failure::integrity(&error) => {
                    io::note(&format!(
                        "workflow-manager: could not use release {version}: {error}; skipping it"
                    ))?;
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let identity = cache.identity()?.unwrap_or_else(|| "None".to_owned());
            output.line(&format!(
                "{version}  {}  sha256 {}  [discovered, {state}; no pin: verified by {identity}]",
                pin.archive, pin.sha256
            ));
            printed += 1;
        }
        Ok(printed)
    }

    // ------------------------------------------------------------ status

    fn print_record(&self, output: &mut Output) -> Result<()> {
        let record = Installation::read(self.target())?;
        output.line(&install::record_head(
            &record.workflow_version,
            &record.profile,
        )?);
        output.line(&format!("  source: {}", describe_source(&record.source)?));
        output.line(&format!(
            "  installed at {}, updated at {}",
            pyops::text(&record.installed_at)?,
            pyops::text(&record.updated_at)?
        ));
        Ok(())
    }

    fn print_in_flight(&self, output: &mut Output) -> Result<()> {
        let (options, _) = advice::options(&self.context(false)?, &Value::None);
        let flight = read_work_items(self.target())?;
        for line in render_work_in_flight(&flight, &self.shown_target(), &options) {
            output.line(&line);
        }
        Ok(())
    }

    /// The retention policy block, then the retention section.
    fn print_retention(
        &self,
        installed: &Value,
        outcome: &Outcome,
        output: &mut Output,
    ) -> Result<()> {
        let state = retention_policy::load(self.target());
        let block = retention_policy::block(&state, self.target());
        let section = retention::section(self.target(), installed, outcome)?;
        output.lines(&block);
        output.lines(&section);
        Ok(())
    }

    fn status(&self, output: &mut Output) -> Result<u8> {
        if !is_managed(self.target()) {
            let release = self.release_for_target()?;
            let found = install::status(self.target(), release.as_deref())?;
            drop(release);
            output.line(&found.render()?);
            if self.options.retention {
                output.lines(&retention::render_note(&retention::not_managed_note(
                    self.target(),
                )));
            }
            let context = self.context(true)?;
            output.line(&format!(
                "next: {}",
                advice::unmanaged_status_step(&context)
            ));
            return Ok(0);
        }
        // The record and the work in flight are read first, then the destinations are checked
        // before anything is resolved, so nothing is written in the repository.
        let installed = self.recorded()?;
        let resolved = (|| {
            if self.args().release_version.is_none() && self.args().release_dir.is_none() {
                refuse_unparseable_record(&installed)?;
            }
            let destinations = self.readonly_destinations(&installed)?;
            let version = match &self.args().release_version {
                Some(version) if !version.is_empty() => Value::Str(version.clone()),
                _ => installed.clone(),
            };
            let release = self.resolve(Some(&version), Some(&destinations), false)?;
            Ok((destinations, release))
        })();
        let (destinations, release) = match resolved {
            Ok(resolved) => resolved,
            Err(error @ Raised::Containment(_)) => {
                self.print_record(output)?;
                self.print_in_flight(output)?;
                self.print_error(&error)?;
                return Ok(1);
            }
            Err(error) if error.is_release_error() => {
                // A typed name that is no version: no report can be measured against it.
                if matches!(&error, Raised::Source(SourceError::NotPublished(e))
                    if e.kind == "not-a-version" && e.origin == VersionOrigin::Option)
                {
                    return Err(error);
                }
                self.print_record(output)?;
                self.print_in_flight(output)?;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let found = install::status(self.target(), Some(&release))?;
        self.note_release_needs(&release)?;
        drop(release);
        output.line(&found.render()?);
        let source = Installation::read(self.target())?.source;
        output.line(&format!("  source: {}", describe_source(&source)?));
        self.print_in_flight(output)?;
        if self.options.retention {
            let outcome = self.retention_outcome(&installed, &destinations)?;
            self.print_retention(&installed, &outcome, output)?;
        }
        let context = self.context(!found.problems.is_empty())?;
        let step = advice::problem_step(&context, &found.problems);
        let doctor = advice::doctor_step(&context);
        output.line(&match step {
            Some(step) => format!("next: {step}; {doctor}"),
            None => format!("next: {doctor}"),
        });
        Ok(u8::from(!(found.verified && found.problems.is_empty())))
    }

    // ------------------------------------------------------------ verify

    fn verify(&self, output: &mut Output) -> Result<u8> {
        let target = self.target();
        let Some(release) = self.release_for_target()? else {
            return Err(Raised::not_managed(not_managed_text(target)));
        };
        let problems = install::verify(target, &release)?;
        self.note_release_needs(&release)?;
        // The script check reads the release's files, and its copy runs.
        let installed = self.recorded()?;
        let alert = alert::alert_lines(
            target,
            &installed,
            || alert::script_state(target, &release, retention::SCRIPT),
            || {
                alert::checked_fetch(
                    target,
                    || {
                        alert::release_script(target, &installed, || {
                            Ok::<&Release, Failure>(&release)
                        })
                    },
                    self.interrupts,
                )
            },
        )?;
        let version = pyops::text(&release.version)?;
        drop(release);
        let shown = self.shown_target();
        if problems.is_empty() {
            output.line(&format!("{shown}: installation matches workflow {version}"));
            output.lines(&alert);
            return Ok(0);
        }
        output.line(&format!("{shown}: {} problem(s)", problems.len()));
        for problem in &problems {
            output.line(&format!("  {problem}"));
        }
        output.lines(&alert);
        let context = self.context(true)?;
        let step = advice::problem_step(&context, &problems);
        output.line(&format!(
            "next: {}",
            step.unwrap_or_else(|| "None".to_owned())
        ));
        Ok(1)
    }

    // ------------------------------------------------------------ doctor

    /// `_refuse_release_resolution`.
    fn refuse_resolution(&self, error: &Raised) -> Result<u8> {
        io::error_line(&format!(
            "error: could not resolve the target release: {}",
            error.message()
        ));
        let context = self.context(false)?;
        if let Some(step) = advice::next_step(error.advice(), &context) {
            io::error_line(&format!("next: {step}"));
        }
        Ok(2)
    }

    /// `doctor --retention --json`: exactly the retention alert as one JSON document.
    fn doctor_json(&self, output: &mut Output) -> Result<u8> {
        let refused = [
            ("--release-version", self.args().release_version.is_some()),
            ("--release-dir", self.args().release_dir.is_some()),
            ("--manager-root", self.args().manager_root.is_some()),
        ];
        if let Some((option, _)) = refused.iter().find(|(_, given)| *given) {
            io::error_line(&format!(
                "error: {option} cannot be used with --json: the alert reads the installed \
                 release only"
            ));
            return Ok(2);
        }
        let target = self.target();
        if !is_managed(target) {
            return Err(Raised::not_managed(not_managed_text(target)));
        }
        let installed = self.recorded()?;
        let planned = refuse_unparseable_record(&installed).and_then(|()| {
            let versions = vec![pyops::text(&installed)?];
            self.plan_destinations(&versions)
        });
        let destinations = match planned {
            Ok(destinations) => destinations,
            Err(error) if error.is_release_error() => return self.refuse_resolution(&error),
            Err(error) => return Err(error),
        };
        let document = retention_alert_json::document(
            target,
            &installed,
            || self.installed_script_state(&installed, &destinations),
            || self.fetch(&installed, &destinations),
        )?;
        output.document(&document.render()?);
        Ok(0)
    }

    fn doctor(&self, output: &mut Output) -> Result<u8> {
        if self.options.json {
            return self.doctor_json(output);
        }
        let target = self.target();
        if !is_managed(target) {
            return Err(Raised::not_managed(not_managed_text(target)));
        }
        let installed = self.recorded()?;
        let chosen = (|| {
            refuse_unparseable_record(&installed)?;
            if self.chooses() {
                let floor = self.floor()?;
                let named = match &installed {
                    Value::Str(name) => Some(name.as_str()),
                    _ => None,
                };
                self.choose_readonly(floor.as_deref(), named)
            } else {
                let destinations = self.readonly_destinations(&installed)?;
                let version = self.args().release_version.clone().map(Value::Str);
                let release = self.resolve_compatible(version.as_ref(), Some(&destinations))?;
                Ok((release, destinations))
            }
        })();
        let (release, destinations) = match chosen {
            Ok(chosen) => chosen,
            Err(error) if error.is_release_error() => return self.refuse_resolution(&error),
            Err(error) => return Err(error),
        };
        let (plan, refusal) = self.plan_or_refusal(&release)?;
        let resolves = self.installed_resolves(&installed, &destinations)?;
        let refusal = refusal.as_ref().and_then(Refusal::of);
        let report =
            self.compatibility_report(plan.as_ref(), refusal.as_ref(), &release, resolves)?;
        drop(release);
        output.write(&render_report(&report));
        // With `--retention` the script runs once: the alert takes the section's report.
        let outcome = match self.options.retention {
            true => Some(self.retention_outcome(&installed, &destinations)?),
            false => None,
        };
        if let Some(outcome) = &outcome {
            self.print_retention(&installed, outcome, output)?;
        }
        let lines = alert::alert_lines(
            target,
            &installed,
            || self.installed_script_state(&installed, &destinations),
            || match outcome {
                Some(outcome) => Ok(outcome),
                None => self.fetch(&installed, &destinations),
            },
        )?;
        output.lines(&lines);
        Ok(report.doctor_exit_code())
    }

    /// The update's plan, or the refusal of local edits or of paths in use.
    fn plan_or_refusal(
        &self,
        release: &SnapshotRelease,
    ) -> Result<(Option<UpdatePlan>, Option<InstallError>)> {
        let from = Origin {
            release,
            source: &release.source,
        };
        let planned = install::plan_update(
            self.target(),
            from,
            self.args().profile.as_deref(),
            self.options.force,
            None,
            self.interrupts,
        );
        match planned {
            Ok(plan) => Ok((Some(plan), None)),
            Err(error @ (InstallError::Drift { .. } | InstallError::Collision { .. })) => {
                Ok((None, Some(error)))
            }
            Err(error) => Err(error.into()),
        }
    }

    fn compatibility_report(
        &self,
        plan: Option<&UpdatePlan>,
        refusal: Option<&Refusal>,
        release: &SnapshotRelease,
        installed_resolved: bool,
    ) -> Result<Report> {
        let versions = self.pins.versions()?;
        let mut latest = match self.default_version() {
            Ok(latest) => Some(latest),
            Err(Raised::Source(SourceError::NotPublished(_))) => None,
            Err(error) => return Err(error),
        };
        // A manifest can hold a version that is no text. Python then sees no target in an empty
        // one, and refuses any other where it is compared with the installed release.
        let named = matches!(release.version, Value::Str(_));
        let target_version = match named || truthy(&release.version) {
            true => pyops::text(&release.version)?,
            false => String::new(),
        };
        if self.chooses() {
            let newer = match &latest {
                Some(latest) => version_key(&target_version)? > version_key(latest)?,
                None => true,
            };
            if newer {
                latest = Some(target_version.clone());
            }
        }
        let mut facts = read_repository(self.target(), self.interrupts)?;
        let context = self.context(false)?;
        facts.options_for = OptionsFor(Rc::new(move |version| {
            let version = version.map_or(Value::None, |v| Value::Str(v.to_owned()));
            advice::options(&context, &version).0
        }));
        let installed = recorded_release(facts.installation.as_ref());
        let cache = self.cache(None)?;
        let metadata = gather_metadata(&cache, installed.as_deref(), release, None)?;
        let mut note = String::new();
        if !self.chooses() && self.discovering() {
            // An explicit run still shows the newest release this run knows to be usable.
            let mut known = versions.clone();
            known.extend(cache.known_local()?);
            known.extend(latest.clone());
            let failed = RefCell::new(None);
            let needs =
                self.latest_filter(&cache, &metadata, &versions, latest.as_deref(), &failed);
            let page = advice::update_manager_page();
            let found = explicit_latest(&known, &metadata, Some(&needs), &page)?;
            drop(needs);
            if let Some(error) = failed.into_inner() {
                return Err(error);
            }
            (latest, note) = found;
        }
        let paths = plan.map(|plan| {
            let writes: Vec<String> = plan.writes.iter().map(|w| w.path.clone()).collect();
            update_paths(&writes, &plan.removals)
        });
        let target_arg = self.shown_target();
        let inputs = ReportInputs {
            paths: paths.as_deref().unwrap_or_default(),
            target_version: Some(&target_version),
            latest_version: latest.as_deref(),
            pinned_versions: &versions,
            refusal,
            installed_unresolved: !installed_resolved,
            target_arg: Some(&target_arg),
            metadata: Some(&metadata),
            latest_note: &note,
        };
        self.interrupts.check()?;
        if !named && !target_version.is_empty() && installed.is_some() {
            crate::compatibility::version_key(&release.version)?;
        }
        Ok(build_report(&facts, &inputs)?)
    }

    // ------------------------------------------------------------ retention

    fn installed_resolves(&self, installed: &Value, destinations: &Destinations) -> Result<bool> {
        // A number or a boolean names no cache entry.
        if !matches!(installed, Value::Str(_)) {
            return Ok(false);
        }
        let resolved = self.cache(None).and_then(|cache| {
            let parent = Some(destinations.snapshot_parent.as_path());
            Ok(cache.resolve(installed, parent, true).map(drop)?)
        });
        match resolved {
            Ok(()) => Ok(true),
            Err(error) if error.is_release_error() => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Whether the installed script is the installed release's.
    fn installed_script_state(
        &self,
        installed: &Value,
        destinations: &Destinations,
    ) -> std::result::Result<ScriptState, Failure> {
        match installed {
            Value::None => return Ok(ScriptState::NoRelease),
            Value::Str(_) => {}
            _ => return Ok(ScriptState::Unchecked),
        }
        let resolved = self.cache(None).and_then(|cache| {
            let parent = Some(destinations.snapshot_parent.as_path());
            Ok(cache.resolve(installed, parent, true)?)
        });
        match resolved {
            Ok(release) => match alert::script_state(self.target(), &release, retention::SCRIPT) {
                Err(Failure::Exception("ReleaseIntegrityError")) => Ok(ScriptState::Unchecked),
                state => state,
            },
            Err(error) if error.is_release_error() => Ok(ScriptState::Unchecked),
            Err(error) => Err(error.into()),
        }
    }

    /// `_installed_release`. `--release-dir` counts when it holds that release.
    fn installed_release(
        &self,
        installed: &Value,
        destinations: &Destinations,
    ) -> Result<SnapshotRelease> {
        if !matches!(installed, Value::Str(_)) {
            return Err(not_a_version(installed, VersionOrigin::Record).into());
        }
        let parent = Some(destinations.snapshot_parent.as_path());
        if let Some(directory) = &self.args().release_dir {
            match local_release(directory, Some(installed), self.pins, parent) {
                Ok(release) => return Ok(release),
                Err(error) => {
                    let error = Raised::from(error);
                    if !error.is_release_error() {
                        return Err(error);
                    }
                }
            }
        }
        Ok(self.cache(None)?.resolve(installed, parent, true)?)
    }

    /// The report of the installed release's own script.
    fn fetch(
        &self,
        installed: &Value,
        destinations: &Destinations,
    ) -> std::result::Result<Outcome, Failure> {
        let target = self.target();
        alert::checked_fetch(
            target,
            || {
                alert::release_script(target, installed, || {
                    Ok(self.installed_release(installed, destinations)?)
                })
            },
            self.interrupts,
        )
    }

    fn retention_outcome(&self, installed: &Value, destinations: &Destinations) -> Result<Outcome> {
        Ok(self.fetch(installed, destinations)?)
    }

    fn plan_destinations(&self, versions: &[String]) -> Result<Destinations> {
        let cache = self.args().release_cache.as_deref().map(os_args::decode);
        Ok(plan_destinations(
            cache.as_deref(),
            &|name| std::env::var_os(name),
            self.target(),
            versions,
            self.interrupts,
        )?)
    }

    /// Where the cache and the snapshot go, decided before anything is written.
    fn readonly_destinations(&self, installed: &Value) -> Result<Destinations> {
        let mut versions = Vec::new();
        if self.args().release_dir.is_none() {
            match &self.args().release_version {
                Some(version) if !version.is_empty() => versions.push(version.clone()),
                _ => match self.default_version() {
                    Ok(version) => versions.push(version),
                    Err(Raised::Source(SourceError::NotPublished(_))) => {}
                    Err(error) => return Err(error),
                },
            }
        }
        // A number names no cache entry.
        if let Value::Str(installed) = installed {
            if !installed.is_empty() {
                versions.push(installed.clone());
            }
        }
        self.plan_destinations(&versions)
    }

    fn cache_root_path(&self) -> Option<PathBuf> {
        let cache = self.args().release_cache.as_deref();
        cache.map(|cache| PathBuf::from(os_args::decode(cache)))
    }
}

fn describe_source(record: &Value) -> Result<String> {
    if *record == Value::None {
        return Ok("not recorded".to_owned());
    }
    let Value::Dict(fields) = record else {
        let message = format!("'{}' object has no attribute 'get'", record.type_name());
        return Err(WorkflowError::stdlib("AttributeError", message).into());
    };
    let get = |key: &str| {
        let found = fields.iter().find(|(known, _)| known == key);
        found.map_or(Value::None, |(_, value)| value.clone())
    };
    let shown = |key: &str| pyops::text(&get(key));
    if get("kind") == Value::Str("local".to_owned()) {
        return Ok("(local, unpublished)".to_owned());
    }
    let mut described = format!(
        "package {} from {} (sha256 {})",
        shown("archive")?,
        shown("repository")?,
        shown("sha256")?
    );
    if get("trust") == Value::Str("discovered".to_owned()) {
        described += &format!(
            " (discovered from {}; no pin, verified by its SHA256SUMS)",
            shown("from")?
        );
    }
    Ok(described)
}

/// A damaged record is never a floor of none, and never a name that reaches the cache.
fn refuse_unparseable_record(installed: &Value) -> Result<()> {
    match installed {
        Value::Str(text) if crate::source::is_strict_version(text) => Ok(()),
        _ => Err(not_a_version(installed, VersionOrigin::Record).into()),
    }
}
