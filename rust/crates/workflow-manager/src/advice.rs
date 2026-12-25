//! Port of `workflow_manager/advice.py`: the next step an error tells the operator to take.
//!
//! It reads no file and asks no Git: what an error does not say arrives in a [`Context`].

use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::{os, py_repr_str};
use workflow_pyvalue::value::Value;

use crate::compatibility::{
    git_command, git_command_text, git_init_command_text, manager_command, render_command,
    rerun_phrase, version_key, writes_withheld, ContainmentError, DataFile, Finding, Options,
    CATALOG_TITLE, NO_DATA_TITLE, UNREADABLE_DATA_TITLE,
};
use crate::install::{
    Drift, InstallError, DIRECTORY_DETAIL, FILE_DETAIL, GIT_DETAIL, OUTSIDE_DETAIL,
    UNKNOWN_GIT_DETAIL,
};
use crate::installation::InstallationError;
use crate::pyops::{shell_quoted, text, truthy};
use crate::release::{ReleaseError, ReleaseIntegrityError, STATE_TEMPLATES};
use crate::source::{Origin, ReleaseFloorError, ReleaseUnavailableError, SourceError, SOURCE_ENV};

pub const PROGRAM: &str = "workflow-manager";

/// Pages are full URLs, because an installed Manager has no `docs/` folder.
pub const DOCS_BASE: &str = "https://github.com/RodrigoFAbreu/workflow-manager/blob/main/docs/";

/// The options that go before the command, in the parser's order, with their placeholders.
pub const GLOBAL_OPTIONS: [(&str, &str); 4] = [
    ("--release-version", "VERSION"),
    ("--release-source", "SOURCE"),
    ("--release-cache", "DIR"),
    ("--release-dir", "DIR"),
];

/// Where a Workflow release's notes live.
pub const WORKFLOW_RELEASES_URL: &str = "https://github.com/RodrigoFAbreu/workflow/releases";

/// The URL of docs page `name`, at `anchor` when given.
pub fn page(name: &str, anchor: Option<&str>) -> String {
    match anchor.filter(|anchor| !anchor.is_empty()) {
        Some(anchor) => format!("{DOCS_BASE}{name}#{anchor}"),
        None => format!("{DOCS_BASE}{name}"),
    }
}

/// The page about repairing Workflow data by hand.
pub fn data_page() -> String {
    page("common-problems.md", Some("repair-workflow-data-by-hand"))
}

pub fn update_manager_page() -> String {
    page("update.md", Some("update-the-manager"))
}

/// The parsed command line, as far as a step quotes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Args {
    pub command: Option<String>,
    pub target: Option<PathBuf>,
    pub release_version: Option<String>,
    pub release_source: Option<String>,
    pub release_cache: Option<String>,
    pub release_dir: Option<PathBuf>,
    pub manager_root: Option<PathBuf>,
    pub profile: Option<String>,
    pub dry_run: bool,
}

/// The facts an error does not hold.
#[derive(Clone, Debug, PartialEq)]
pub struct Context {
    pub args: Args,
    /// The record's `workflow_version`, of any type.
    pub installed_version: Value,
    /// Whether the record was read, so that `installed_version` is what it holds (`null` and
    /// `""` included) and not "unknown".
    pub installed_recorded: bool,
    pub cache_dir: Option<String>,
    /// The `workflow_version` that `--release-dir` holds, of any type.
    pub release_dir_version: Value,
    pub missing_templates: Vec<&'static str>,
    pub data_findings: Vec<Finding>,
    /// Whether the target holds Workflow data.
    pub holds_data: bool,
    /// The Workflow data files the findings name, with what is wrong with each.
    pub data_files: Vec<DataFile>,
    /// Whether the record's source is a local, unpublished release.
    pub installed_local: bool,
}

impl Default for Context {
    fn default() -> Self {
        Context {
            args: Args::default(),
            installed_version: Value::None,
            installed_recorded: false,
            cache_dir: None,
            release_dir_version: Value::None,
            missing_templates: Vec::new(),
            data_findings: Vec::new(),
            holds_data: false,
            data_files: Vec::new(),
            installed_local: false,
        }
    }
}

impl Context {
    /// Whether a command that writes Workflow data may not be printed.
    pub fn withheld(&self) -> bool {
        writes_withheld(
            &self.data_findings,
            &self.missing_templates,
            self.holds_data,
        )
    }

    pub fn target(&self) -> String {
        let target = self.args.target.as_deref();
        target.map_or_else(String::new, os::path_text)
    }
}

/// An error a command ends with, by the Python class that picks its step.
#[derive(Clone, Copy, Debug)]
pub enum Failure<'a> {
    TargetNotFound,
    NotAGitRepository,
    AlreadyManaged,
    NotManaged,
    UnknownProfile,
    Drift,
    Collision(&'a [Drift]),
    Installation(&'a InstallationError),
    Source(&'a SourceError),
    Release(&'a ReleaseError),
    Containment(&'a ContainmentError),
    /// Any other Python exception.
    Python(&'a WorkflowError),
    /// An error that has no step: `InstallError` itself, or a Ctrl-C.
    NoStep,
}

impl<'a> From<&'a InstallError> for Failure<'a> {
    fn from(error: &'a InstallError) -> Self {
        match error {
            InstallError::TargetNotFound(_) => Failure::TargetNotFound,
            InstallError::NotAGitRepository(_) => Failure::NotAGitRepository,
            InstallError::AlreadyManaged(_) => Failure::AlreadyManaged,
            InstallError::NotManaged(_) => Failure::NotManaged,
            InstallError::UnknownProfile(_) => Failure::UnknownProfile,
            InstallError::Drift { .. } => Failure::Drift,
            InstallError::Collision { collisions, .. } => Failure::Collision(collisions),
            InstallError::Installation(error) => Failure::Installation(error),
            InstallError::Release(error) => Failure::Release(error),
            InstallError::Python(error) => Failure::Python(error),
            InstallError::Install(_) | InstallError::Interrupted => Failure::NoStep,
        }
    }
}

/// The global options named among `unrecognized` arguments, in the parser's order.
/// `--opt=value` counts as `--opt`.
pub fn misplaced_global_options(unrecognized: &[String]) -> Vec<&'static str> {
    let named = |option: &str| {
        let mut tokens = unrecognized.iter();
        tokens.any(|token| token.split('=').next() == Some(option))
    };
    let options = GLOBAL_OPTIONS.iter().map(|(option, _)| *option);
    options.filter(|option| named(option)).collect()
}

/// The step for a missing or unknown COMMAND.
pub fn command_step() -> String {
    format!("run `{PROGRAM} --help` to list the commands")
}

/// The usage pattern for global options written after the command. `misplaced` is what
/// [`misplaced_global_options`] gave. Every value is a placeholder.
pub fn global_option_step(misplaced: &[&str], command: Option<&str>) -> String {
    let options: Vec<String> = GLOBAL_OPTIONS
        .iter()
        .filter(|(option, _)| misplaced.contains(option))
        .map(|(option, placeholder)| format!("[{option} {placeholder}]"))
        .collect();
    let tail = match command {
        Some("releases") => String::new(),
        Some("package") => " package SUBCOMMAND ARGS".to_owned(),
        Some(command) if !command.is_empty() => format!(" {command} TARGET"),
        _ => " COMMAND TARGET".to_owned(),
    };
    let words = format!("{PROGRAM} {}{tail}", options.join(" "));
    format!(
        "global options go before the command, as in the pattern `{words}`; see {}",
        page("exit-codes.md", Some("global-options"))
    )
}

/// Whether the command writes the repository: `bootstrap`, and `update` without `--dry-run`.
pub fn writes_repository(args: &Args) -> bool {
    match args.command.as_deref() {
        Some("bootstrap") => true,
        Some("update") => !args.dry_run,
        _ => false,
    }
}

/// `if value` of an optional string.
fn filled(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|value| !value.is_empty())
}

fn string(value: Option<&str>) -> Value {
    value.map_or(Value::None, |value| Value::Str(value.to_owned()))
}

/// `str(value)`
fn shown(value: &Value) -> String {
    text(value).unwrap_or_default()
}

/// The global options a printed command carries, and a note when `--release-dir` had to be left
/// out. `version` is the release the command uses, `None` when it names none.
/// `--release-dir D` is carried only when D holds that release.
pub fn options(context: &Context, version: &Value) -> (Options, Option<String>) {
    carried_options(context, version, true)
}

fn carried_options(
    context: &Context,
    version: &Value,
    with_directory: bool,
) -> (Options, Option<String>) {
    let args = &context.args;
    let mut options = Options::new();
    let mut add = |flag: &str, value: String| options.push((flag.to_owned(), value));
    if let Some(source) = filled(&args.release_source) {
        add("--release-source", source.to_owned());
    }
    if let Some(cache) = filled(&args.release_cache) {
        add("--release-cache", cache.to_owned());
    }
    let mut note = None;
    if let Some(directory) = args.release_dir.as_deref().filter(|_| with_directory) {
        let directory = os::path_text(directory);
        let held = &context.release_dir_version;
        if *version == Value::None || *held == Value::None || held == version {
            add("--release-dir", directory);
        } else {
            let (held, version) = (shown(held), shown(version));
            note = Some(format!(
                "--release-dir {directory} holds {held}, so it is left out; the installed \
                 release {version} comes from the cache or --release-source"
            ));
        }
    }
    (options, note)
}

/// `--profile=P` after a `bootstrap` or `update` that was given one other than `full`.
fn add_profile(words: &mut Vec<String>, args: &Args) {
    let writing = matches!(
        words.first().map(String::as_str),
        Some("bootstrap" | "update")
    );
    if let Some(profile) = args.profile.as_deref().filter(|p| writing && *p != "full") {
        words.insert(1, format!("--profile={profile}"));
    }
}

fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// The rendered command, or `None` when it writes and the Workflow data is incomplete (the
/// caller prints [`data_step`] instead), and the note of [`options`].
fn command(
    context: &Context,
    words: &[&str],
    version: Option<&str>,
    target: Option<&str>,
    with_directory: bool,
) -> (Option<String>, Option<String>) {
    let (options, note) = carried_options(context, &string(version), with_directory);
    let mut words = owned(words);
    add_profile(&mut words, &context.args);
    let built = manager_command(&words, version, context.withheld(), target, &options);
    (built.map(|built| built.render()), note)
}

/// [`command`] on the target, with the release the operator named.
fn on_target(context: &Context, words: &[&str]) -> (Option<String>, Option<String>) {
    let version = context.args.release_version.as_deref();
    command(context, words, version, Some(&context.target()), true)
}

/// A command that writes nothing is never withheld.
fn read_only(context: &Context, words: &[&str], version: Option<&str>) -> String {
    let (built, _) = command(context, words, version, Some(&context.target()), true);
    built.unwrap_or_default()
}

fn noted(mut step: String, note: Option<String>) -> String {
    if let Some(note) = note {
        step += &format!(". {note}");
    }
    step
}

fn git(repo: &str, words: &[&str], inspection: bool) -> String {
    git_command_text(repo, &owned(words), inspection).render()
}

/// The two history readers for `path`: `log` lists revisions and `show` prints a stored blob.
fn history(repo: &str, path: &str) -> (String, String) {
    let log = [
        "--no-pager",
        "log",
        "--oneline",
        "--no-show-signature",
        "--",
        path,
    ];
    let blob = format!("HEAD:{path}");
    let show = ["--no-pager", "show", "--no-textconv", &blob];
    (git(repo, &log, true), git(repo, &show, true))
}

/// The one step for Workflow data that is missing, unreadable or malformed in `repo`. It never
/// prints a command that writes the file: the operator decides which copy is the good one.
pub fn data_step(repo: &str, files: &[DataFile]) -> String {
    let page = data_page();
    if files.is_empty() {
        let check = git(repo, &["rev-parse", "--git-dir"], true);
        return format!(
            "the Workflow data in {repo} could not be inspected completely: make sure `{check}` \
             works here, or review the parts the report names by hand; this Manager prints no \
             command that writes Workflow data, and an update is not a repair for it ({page})"
        );
    }
    let mut clauses = Vec::new();
    for item in files {
        let path = &item.path;
        let full = format!("{repo}/{path}");
        let backup = item.backup.as_deref().filter(|b| !b.is_empty());
        if let Some(backup) = backup.filter(|_| item.state == "malformed") {
            let copy = render_command(&owned(&[
                "cp",
                "-p",
                "--",
                &full,
                &format!("{repo}/{backup}"),
            ]));
            clauses.push(format!("save a copy of {path} first: `{copy}`"));
        } else if item.state == "unreadable" {
            let list = render_command(&owned(&["ls", "-ld", "--", &full]));
            clauses.push(format!(
                "check the permissions and owner of {path}: `{list}`"
            ));
        }
        let (log, show) = history(repo, path);
        clauses.push(format!(
            "see where a good copy of {path} is with `{log}` and `{show}`"
        ));
    }
    let names: Vec<&str> = files.iter().map(|item| item.path.as_str()).collect();
    format!(
        "Workflow data is missing or damaged ({}): {}; this Manager prints no command that \
         writes it, and an update is not a repair for it, so decide which copy is good and put \
         it back yourself ({page})",
        names.join(", "),
        clauses.join("; ")
    )
}

fn context_data_step(context: &Context) -> String {
    data_step(&context.target(), &context.data_files)
}

fn no_bootstrap(context: &Context) -> String {
    format!(
        "{}; No bootstrap command is offered until the Workflow data named above is back in \
         place ({})",
        context_data_step(context),
        data_page()
    )
}

/// "run `command` again", or the withheld phrase while a write is withheld.
fn again(command: Option<String>) -> String {
    match command {
        Some(command) => format!("run `{command}` again"),
        None => rerun_phrase(true, true, &data_page(), ""),
    }
}

/// The withheld phrase for a command that writes.
fn not_again() -> String {
    again(None)
}

/// The release-version caveat of a bootstrap over existing Workflow data.
fn caveat(context: &Context) -> String {
    if !context.holds_data || filled(&context.args.release_version).is_some() {
        return String::new();
    }
    let target = context.target();
    let (versioned, _) = command(context, &["bootstrap"], Some("V"), Some(&target), true);
    let versioned = versioned.unwrap_or_default();
    let (log, _) = history(&target, "docs/ai-workflow/WORKFLOW_STATE.json");
    format!(
        "; a bootstrap with no --release-version installs the newest release over state an \
         older release wrote: to stay on the release the repository was on, run `{versioned}` \
         with V that release (`{log}` lists the history)"
    )
}

fn bootstrap_step(context: &Context, lead: &str, tail: &str) -> String {
    if context.withheld() {
        return no_bootstrap(context);
    }
    let (command, note) = on_target(context, &["bootstrap"]);
    let command = command.unwrap_or_default();
    noted(format!("{lead} `{command}`{tail}{}", caveat(context)), note)
}

/// Whether a directory or a file is in the way of one, which `--force` cannot replace.
pub fn not_a_directory_tail(collisions: &[Drift]) -> bool {
    let details = [DIRECTORY_DETAIL, FILE_DETAIL];
    collisions
        .iter()
        .any(|d| details.contains(&d.detail.as_str()))
}

/// Whether a path is refused because of where it leads.
pub fn force_cannot_help(collisions: &[Drift]) -> bool {
    let details = [OUTSIDE_DETAIL, GIT_DETAIL, UNKNOWN_GIT_DETAIL];
    collisions
        .iter()
        .any(|d| details.contains(&d.detail.as_str()))
}

/// The step when [`force_cannot_help`].
pub fn forbidden_step(collisions: &[Drift], repo: &str) -> String {
    if collisions.iter().any(|d| d.detail == UNKNOWN_GIT_DETAIL) {
        let words = owned(&["rev-parse", "--git-dir"]);
        let check = git_command(Path::new(repo), &words, true).render();
        return format!(
            "nothing was changed, and --force cannot go past this. Make sure `{check}` works, \
             then run the same command again"
        );
    }
    "nothing was changed, and --force cannot go past this. Where a line names a link you made, \
     put a file or folder in its place. Where it names a path you do not know, do not trust this \
     repository's `.workflow-manager/installation.json`"
        .to_owned()
}

// ------------------------------------------------------------------ rows

fn target_not_found(context: &Context) -> String {
    let init = git_init_command_text(&context.target()).render();
    let (command, _) = on_target(context, &["bootstrap"]);
    format!(
        "create the repository first with `{init}`, then {}",
        again(command)
    )
}

fn not_a_repository(context: &Context) -> String {
    let init = git_init_command_text(&context.target()).render();
    let (command, _) = on_target(context, &["bootstrap"]);
    format!(
        "run `{init}` (or give the repository's top directory, the one holding .git), then {}",
        again(command)
    )
}

fn already_managed(context: &Context) -> String {
    let (doctor, _) = on_target(context, &["doctor"]);
    let doctor = doctor.unwrap_or_default();
    let (update, note) = on_target(context, &["update"]);
    let Some(update) = update else {
        let data = context_data_step(context);
        return format!("{data}; `{doctor}` shows what an update would do");
    };
    let step = format!(
        "to move it to another release run `{update}`; `{doctor}` shows what that would do first"
    );
    noted(step, note)
}

fn not_installed(context: &Context) -> String {
    let status = read_only(context, &["status"], None);
    format!(
        "there is nothing to uninstall; check the path, or run `{status}` to see whether the \
         Manager manages it"
    )
}

/// An installation record that cannot be read.
fn record_unreadable(context: &Context) -> String {
    let repo = context.target();
    let folder = shell_quoted(&format!("{repo}/.workflow-manager"));
    if context.withheld() {
        return format!("delete {folder}; {}", no_bootstrap(context));
    }
    let (command, note) = command(context, &["bootstrap"], Some("V"), Some(&repo), true);
    let command = command.unwrap_or_default();
    let (log, _) = history(&repo, ".workflow-manager/installation.json");
    let blob = "REV:.workflow-manager/installation.json";
    let show = git(&repo, &["--no-pager", "show", "--no-textconv", blob], true);
    let step = format!(
        "delete {folder}, then run `{command}`, with V the release the repository was on \
         (`{log}` lists the revisions and `{show}` shows its workflow_version); a bootstrap \
         with no version installs the newest release. Repository-local state is not stored \
         there and is not affected. If bootstrap lists files in the way, they are files you \
         edited or files of a different release than V; keep a copy of any edit, then add --force"
    );
    noted(step, note)
}

fn unknown_profile(context: &Context) -> String {
    format!(
        "the installation record names a profile this Manager does not know: if a newer Manager \
         wrote it, upgrade the Manager ({}); otherwise the record is damaged, so take this step: \
         {}",
        update_manager_page(),
        record_unreadable(context)
    )
}

fn drift(context: &Context) -> String {
    let (dry, _) = on_target(context, &["update", "--dry-run"]);
    let dry = dry.unwrap_or_default();
    let (force, note) = on_target(context, &["update", "--force"]);
    let Some(force) = force else {
        let data = context_data_step(context);
        return format!("{data}; `{dry}` previews what an update would do");
    };
    let step = format!(
        "keep a copy of any file a `modified:` line above names, then run `{force}` to replace \
         those files with the release's; `{dry}` previews it first"
    );
    noted(step, note)
}

fn collision(context: &Context, collisions: &[Drift]) -> String {
    if force_cannot_help(collisions) {
        return forbidden_step(collisions, &context.target());
    }
    let name = context.args.command.as_deref().unwrap_or("bootstrap");
    let held = || format!("{}; {}", context_data_step(context), not_again());
    let (step, note) = if not_a_directory_tail(collisions) {
        let (plain, note) = on_target(context, &[name]);
        let step = plain.map_or_else(held, |plain| {
            format!(
                "move or remove that directory, or that file where a directory goes (--force \
                 cannot replace either), then run `{plain}` again"
            )
        });
        (step, note)
    } else {
        let (force, note) = on_target(context, &[name, "--force"]);
        let step = force.map_or_else(held, |force| {
            format!(
                "move your own files away and run the same command again, or add --force to \
                 replace them with the release's: `{force}`"
            )
        });
        (step, note)
    };
    noted(step, note)
}

fn os_error(context: &Context) -> String {
    if writes_repository(&context.args) {
        if context.withheld() {
            let data = context_data_step(context);
            return format!("fix the cause named above; {data}; {}", not_again());
        }
        return format!(
            "fix the cause named above, then run the same command again; if it then lists a \
             file as modified or in the way that you did not edit, it is a partial write from \
             this run, and adding --force replaces it ({})",
            page("common-problems.md", Some("an-install-stopped-part-way"))
        );
    }
    if context.args.command.as_deref() == Some("uninstall") {
        return "fix the cause named above, then run the same command again (it removes only \
                what is left)"
            .to_owned();
    }
    "fix the cause named above (often a permission), then run the same command again; this \
     command writes nothing in the repository"
        .to_owned()
}

// -------------------------------------------------------- verify and status

/// The path of a `KIND: PATH (...)` problem line.
fn problem_path<'a>(line: &'a str, kind: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(kind)?.strip_prefix(": ")?;
    rest.split(" (").next()
}

/// The one next step for the problem lines `verify` and `status` print.
pub fn problem_step(context: &Context, problems: &[String]) -> Option<String> {
    if problems.is_empty() {
        return None;
    }
    let recorded = context.installed_recorded || context.installed_version != Value::None;
    let installed = if recorded {
        context.installed_version.clone()
    } else {
        string(context.args.release_version.as_deref())
    };
    let missing: Vec<DataFile> = problems
        .iter()
        .filter_map(|line| problem_path(line, "missing"))
        .filter(|path| STATE_TEMPLATES.contains(path))
        .map(|path| DataFile {
            path: path.to_owned(),
            state: "missing",
            backup: None,
        })
        .collect();
    if !missing.is_empty() {
        return Some(data_step(&context.target(), &missing));
    }
    let mut unexpected = problems.iter();
    if let Some(path) = unexpected.find_map(|line| problem_path(line, "unexpected")) {
        return Some(format!(
            "move {path} away or delete it if it is not yours; an update refuses to run over it \
             unless it already holds the release's bytes, or you add --force (--force cannot \
             replace a directory)"
        ));
    }
    let any = |prefix: &str| problems.iter().any(|line| line.starts_with(prefix));
    if any("release: ") {
        return Some(
            "the release package failed its own check, so the comparison is unreliable: run the \
             command again (a cache entry that fails its pin is discarded and downloaded afresh)"
                .to_owned(),
        );
    }
    if any("version: ") {
        if needs_directory(context, &installed, recorded) {
            return Some(directory_step(&installed));
        }
        let (update, _) = on_target(context, &["update"]);
        let step = format!(
            "you compared with a release other than the installed one: leave out \
             --release-version and --release-dir to compare with workflow {}",
            shown(&installed)
        );
        return Some(match update {
            None => format!("{step}; {}", context_data_step(context)),
            Some(update) => format!("{step}, or run `{update}` to move the repository"),
        });
    }
    Some(repair_step(context, &installed, recorded))
}

/// Whether the installed release can be named only through a `--release-dir` that holds it: a
/// version that is not text, or is empty, can never equal what `--release-version` takes.
fn needs_directory(context: &Context, installed: &Value, recorded: bool) -> bool {
    if !recorded || matches!(installed, Value::Str(text) if !text.is_empty()) {
        return false;
    }
    let carried = context.args.release_dir.is_some();
    !(carried && context.release_dir_version == *installed)
}

fn directory_step(installed: &Value) -> String {
    let holding = match installed {
        Value::None => "a release directory is needed (no workflow_version recorded)".to_owned(),
        Value::Str(text) if text.is_empty() => {
            "a release directory holding '' is needed".to_owned()
        }
        _ => format!("a release directory holding {} is needed", shown(installed)),
    };
    format!("{holding}: run the command again with --release-dir DIR")
}

fn repair_step(context: &Context, installed: &Value, recorded: bool) -> String {
    let text_version = match installed {
        Value::Str(text) if !text.is_empty() => Some(text.as_str()),
        _ => None,
    };
    let local = context.installed_local && context.release_dir_version != *installed;
    if local || needs_directory(context, installed, recorded) {
        return directory_step(installed);
    }
    let target = context.target();
    let update = |words: &[&str]| command(context, words, text_version, Some(&target), true);
    let (command, note) = update(&["update"]);
    // `update --dry-run` compares versions, and refuses a release whose version is not dotted
    // numbers, so it is not offered then.
    let dry = update(&["update", "--dry-run"]).0;
    let dry = dry.filter(|_| version_key(installed).is_ok());
    let Some(command) = command else {
        let data = context_data_step(context);
        return match dry {
            Some(dry) => format!("{data}; `{dry}` previews what an update would do"),
            None => data,
        };
    };
    let preview = dry.map_or_else(String::new, |dry| format!("; `{dry}` previews it"));
    let step = format!(
        "to put the release's files back run `{command}` (add --force if a line says \
         \"modified: PATH\" for a release file: that replaces your edit, so keep a copy \
         first){preview}"
    );
    noted(step, note)
}

/// After a successful `bootstrap` or `update`.
pub fn success_step(context: &Context) -> String {
    let (options, _) = options(context, &context.installed_version);
    let target = context.target();
    let verify = manager_command(&owned(&["verify"]), None, false, Some(&target), &options);
    let verify = verify.map_or_else(String::new, |verify| verify.render());
    let status = git(&target, &["status"], false);
    format!("run `{verify}`, then review and commit what changed (`{status}`)")
}

/// After the work-in-flight block of `status`.
pub fn doctor_step(context: &Context) -> String {
    let doctor = read_only(context, &["doctor"], None);
    format!("`{doctor}` reports what an update would meet")
}

/// Stdout of `status` for a target that is not managed.
pub fn unmanaged_status_step(context: &Context) -> String {
    bootstrap_step(context, "run", " to install the Workflow")
}

// ------------------------- releases, sources, the cache, packages and containment

/// The commands that read or write a target and so can resolve a release.
const TARGET_COMMANDS: [&str; 5] = ["bootstrap", "update", "verify", "status", "doctor"];

/// Whether the command being advised writes the repository while a write is withheld.
fn writes_held(context: &Context) -> bool {
    writes_repository(&context.args) && context.withheld()
}

fn held_rerun(context: &Context) -> String {
    format!("{}; {}", context_data_step(context), not_again())
}

/// The place a release comes from that a rebuilt command replaces by a placeholder.
enum Place {
    Directory,
    Source,
    Cache,
}

/// The command the operator ran, rebuilt with `place` replaced by `DIR` or `MIRROR`. A command
/// that names no target is shown as the `bootstrap` of a target placeholder.
fn operator_command(context: &Context, place: Option<Place>, version: Option<&str>) -> String {
    let args = &context.args;
    let mut name = args.command.as_deref().unwrap_or_default();
    let mut target = context.target();
    if !TARGET_COMMANDS.contains(&name) || target.is_empty() {
        name = "bootstrap";
        if target.is_empty() {
            target = "TARGET".to_owned();
        }
    }
    let mut words = vec![name.to_owned()];
    add_profile(&mut words, args);
    if name == "update" && args.dry_run {
        words.push("--dry-run".to_owned());
    }
    let source = match place {
        Some(Place::Source) => Some("MIRROR"),
        _ => filled(&args.release_source),
    };
    let cache = match place {
        Some(Place::Cache) => Some("DIR"),
        _ => filled(&args.release_cache),
    };
    let directory = match place {
        Some(Place::Directory) => Some("DIR".to_owned()),
        Some(Place::Source | Place::Cache) => None,
        None => args.release_dir.as_deref().map(os::path_text),
    };
    let options: Options = [
        ("--release-source", source.map(str::to_owned)),
        ("--release-cache", cache.map(str::to_owned)),
        ("--release-dir", directory),
    ]
    .into_iter()
    .filter_map(|(flag, value)| Some((flag.to_owned(), value?)))
    .collect();
    let built = manager_command(&words, version, false, Some(&target), &options);
    built.map_or_else(String::new, |built| built.render())
}

/// [`operator_command`] with the release the operator named.
fn rebuilt(context: &Context, place: Place) -> String {
    let version = context.args.release_version.as_deref();
    operator_command(context, Some(place), version)
}

fn none_pinned(context: &Context) -> String {
    let upgrade = format!("upgrade the Manager ({})", update_manager_page());
    if writes_held(context) {
        return format!("{upgrade}; {}", context_data_step(context));
    }
    format!(
        "{upgrade}, or install an unpackaged release directory: `{}`",
        rebuilt(context, Place::Directory)
    )
}

/// `" to NEEDS or newer"`
fn needs_text(needs: Option<&str>) -> String {
    let needs = needs.filter(|needs| !needs.is_empty());
    needs.map_or_else(String::new, |needs| format!(" to {needs} or newer"))
}

fn floor(context: &Context, error: &ReleaseFloorError) -> String {
    let step = if error.kind == "manager" {
        let needs = needs_text(error.needs.as_deref());
        format!("upgrade the Manager{needs} ({})", update_manager_page())
    } else if writes_held(context) {
        return held_rerun(context);
    } else {
        match error.kind {
            "archive" => {
                "connect to a network that serves the release's archive, or point the Manager at \
                 a mirror that holds it with --release-source"
            }
            "pinned-only" => {
                "run the command again without --pinned-only (and with \
                 WORKFLOW_MANAGER_PINNED_ONLY unset) so the Manager may install the release it \
                 discovers"
            }
            "none-at-floor" => {
                "the source was read and holds no release at or above it: point the Manager at a \
                 source that does with --release-source, or name a release with --release-version"
            }
            _ => {
                "connect to the network and run the command again, or point the Manager at a \
                 mirror with --release-source"
            }
        }
        .to_owned()
    };
    format!(
        "{step}; a bare update never installs a release older than the installed Workflow {}",
        error.installed
    )
}

fn incompatible(context: &Context, needs: &str) -> String {
    let needs = needs_text(Some(needs));
    let upgrade = format!("upgrade the Manager{needs} ({})", update_manager_page());
    if writes_held(context) {
        return format!("{upgrade}; {}", held_rerun(context));
    }
    format!("{upgrade}, then run the same command again")
}

/// The step for a release-coverage finding: the cause of the missing data, and that `update`
/// itself is not refused.
pub fn coverage_step(title: &str) -> Result<String, WorkflowError> {
    Ok(match title {
        NO_DATA_TITLE => format!(
            "read the release notes at {WORKFLOW_RELEASES_URL}, then decide; `update` itself is \
             not refused. A newer Manager may carry the data ({})",
            update_manager_page()
        ),
        UNREADABLE_DATA_TITLE => "connect to the network, or point --release-source at a mirror \
                                  that holds the release's manifest, then run the check again; \
                                  `update` itself is not refused"
            .to_owned(),
        CATALOG_TITLE => "name a source that lists its releases: a directory mirror, or the \
                          default source (--release-source), then run the check again; `update` \
                          itself is not refused"
            .to_owned(),
        _ => {
            let message = format!("not a release-coverage title: {}", py_repr_str(title));
            return Err(WorkflowError::builtin("ValueError", message));
        }
    })
}

fn unpinned(context: &Context) -> String {
    let upgrade = format!(
        "a published release needs a newer Manager that pins it, or a run without \
         --pinned-only: upgrade the Manager ({})",
        update_manager_page()
    );
    if writes_held(context) {
        return format!("{upgrade}; {}", held_rerun(context));
    }
    format!(
        "{upgrade}, then run the command again. An unpublished release directory installs with \
         `{}`",
        rebuilt(context, Place::Directory)
    )
}

fn not_a_version(context: &Context, origin: Origin) -> String {
    let args = &context.args;
    if origin == Origin::Option {
        let (releases, _) = command(context, &["releases"], None, None, true);
        let step = format!(
            "name a release as X.Y.Z, for example `--release-version 2.12.0` (without a leading \
             v); `{}` lists the names",
            releases.unwrap_or_default()
        );
        return match writes_held(context) {
            true => format!("{step}; {}", held_rerun(context)),
            false => step,
        };
    }
    // The installation record is the damaged input: never tell the operator to change an option
    // they did not type, and never name a run that is refused.
    let record =
        "repair or re-bootstrap the installation record (.workflow-manager/installation.json)";
    if let Some(name @ ("status" | "verify")) = args.command.as_deref() {
        let same = read_only(context, &[name], Some("X.Y.Z"));
        let local = operator_command(context, Some(Place::Directory), None);
        return format!(
            "{record}, or run `{same}` against an explicit release, or `{local}` against an \
             unpackaged release directory"
        );
    }
    let null = context.installed_recorded && context.installed_version == Value::None;
    let target = context.target();
    let (fix, _) = command(context, &["update"], Some("X.Y.Z"), Some(&target), !null);
    let Some(fix) = fix else {
        return held_rerun(context);
    };
    if !null {
        return format!("{record}, or fix it with `{fix}`");
    }
    // A null record: the one step is the explicit update that rewrites it. A --release-dir is
    // left out, since the release to install is not known; the clause says so instead.
    let mut step = format!(
        "run `{fix}` (X.Y.Z is the release to install): it updates the installation record to \
         that release"
    );
    if args.dry_run {
        step += " -- a real update, not a dry run";
    }
    if let Some(directory) = args.release_dir.as_deref() {
        let quoted = shell_quoted(&os::path_text(directory));
        step += &format!(
            "; --release-dir {quoted} is left out: name it too if {quoted} holds release X.Y.Z"
        );
    }
    step
}

fn fetch_url(context: &Context, error: &ReleaseUnavailableError) -> String {
    let version = match filled(&error.version) {
        Some(version) => format!("{version}/"),
        None => "the release's directory".to_owned(),
    };
    if writes_held(context) {
        return held_rerun(context);
    }
    format!(
        "connect to the network and run the same command again, or point the Manager at a mirror \
         that holds {version} (a directory, or a URL with {{version}}): `{}`",
        rebuilt(context, Place::Source)
    )
}

fn fetch_directory(error: &ReleaseUnavailableError) -> String {
    let version = match filled(&error.version) {
        Some(version) => format!("has no {version}/"),
        None => "holds no directory per release".to_owned(),
    };
    format!(
        "the source directory {} {version} with SHA256SUMS, the archive and the manifest asset: \
         fix --release-source (or ${SOURCE_ENV}), or leave it unset to download",
        error.source.as_deref().unwrap_or("None")
    )
}

fn unavailable(context: &Context, error: &ReleaseUnavailableError) -> Option<String> {
    Some(match error.kind? {
        "fetch-url" => fetch_url(context, error),
        "fetch-directory" => fetch_directory(error),
        "no-version-field" => "write the source as a directory, or as a URL with {version} in \
                               it, for example https://host/releases/v{version}/"
            .to_owned(),
        "source-response" => "the source answered with something that is not a Workflow package \
                              or a safe redirect; check --release-source, or leave it unset to \
                              use the published releases"
            .to_owned(),
        "cache-store" => cache_store(context),
        _ => return None,
    })
}

fn cache_dir(context: &Context) -> &str {
    filled(&context.cache_dir).unwrap_or("the release cache")
}

fn cache_store(context: &Context) -> String {
    let cache = cache_dir(context);
    if writes_held(context) {
        let rerun = held_rerun(context);
        return format!("free space or fix permissions on {cache}; {rerun}");
    }
    format!(
        "free space or fix permissions on {cache}, or choose another cache: `{}`",
        rebuilt(context, Place::Cache)
    )
}

const REPORT: &str = "install nothing from this download and report it to the Manager's \
                      maintainer with this message";

fn digest(context: &Context) -> String {
    if writes_held(context) {
        let rerun = held_rerun(context);
        return format!("{rerun}; if the digests differ on a later run, {REPORT}");
    }
    format!(
        "run the same command again (it downloads afresh). If the digests differ again, {REPORT}"
    )
}

fn cache_changed(context: &Context) -> String {
    let cache = cache_dir(context);
    if writes_held(context) {
        let rerun = held_rerun(context);
        return format!("another process is writing {cache}; {rerun}");
    }
    format!(
        "another process is writing the release cache {cache}; wait for it to finish and run \
         the command again"
    )
}

/// Whether the release came from a directory the operator named.
fn from_directory(args: &Args) -> bool {
    args.release_dir.is_some() || args.manager_root.is_some()
}

fn local_release(context: &Context) -> String {
    let args = &context.args;
    let option = match args.release_dir.is_none() && args.manager_root.is_some() {
        true => "--manager-root",
        false => "--release-dir",
    };
    format!(
        "use an unmodified copy of the release directory, or leave {option} out so the Manager \
         uses the published, checksummed package"
    )
}

fn damaged(context: &Context) -> String {
    if from_directory(&context.args) {
        return local_release(context);
    }
    if writes_held(context) {
        return format!("{}; if it persists, {REPORT}", held_rerun(context));
    }
    format!(
        "run the command again (a cache entry that fails its pin is discarded and downloaded \
         afresh, so this should not recur); if it persists, {REPORT}"
    )
}

fn package_build() -> String {
    "give a Workflow release directory, the one holding manifest.json: `workflow-manager \
     package build DIR --out OUT`"
        .to_owned()
}

fn manifest_shape(context: &Context, error: &ReleaseIntegrityError) -> String {
    if context.args.command.as_deref() == Some("package") {
        return package_build();
    }
    if from_directory(&context.args) {
        return local_release(context);
    }
    // The release came from a source: its published metadata is at fault, and a published
    // release is never edited.
    let release = match truthy(&error.version) {
        true => format!("Workflow {}", shown(&error.version)),
        false => "the release".to_owned(),
    };
    let (lead, alternative) = if error.newer_manager {
        let lead = format!(
            "{release}'s release metadata (its manifest's `manager` block) needs a newer Manager \
             than this one: upgrade the Manager ({})",
            update_manager_page()
        );
        (lead, "or install an earlier usable release")
    } else {
        let lead = format!(
            "{release}'s published release metadata (its manifest's `manager` block) is \
             malformed, and a published release is never edited: use a newer Workflow release \
             that corrects it, or a mirror that serves a corrected copy (--release-source)"
        );
        (lead, "or install an earlier usable release")
    };
    if writes_held(context) {
        return format!("{lead}; {}", held_rerun(context));
    }
    format!(
        "{lead}, {alternative}: `{}`",
        operator_command(context, None, Some("VERSION"))
    )
}

fn integrity(context: &Context, error: &ReleaseIntegrityError) -> Option<String> {
    let package = context.args.command.as_deref() == Some("package");
    Some(match error.kind? {
        "digest" => digest(context),
        "cache-changed" => cache_changed(context),
        "pin-file" => format!(
            "the Manager's own pin file is damaged; reinstall the Manager: {}",
            update_manager_page()
        ),
        "local-release" => local_release(context),
        "damaged" => damaged(context),
        "package" if package => "download the archive again and compare it with SHA256SUMS: \
                                 `sha256sum -c SHA256SUMS`"
            .to_owned(),
        "package" => digest(context),
        "package-build" => package_build(),
        "manifest-shape" => manifest_shape(context, error),
        _ => return None,
    })
}

fn containment(context: &Context, error: &ContainmentError) -> Option<String> {
    let another = || rebuilt(context, Place::Cache);
    Some(match error.kind {
        "git" => format!(
            "make sure Git runs here (`{}`), then run the command again",
            git(&context.target(), &["rev-parse", "--git-dir"], true)
        ),
        "cache-inside" | "cache-entry" => format!("choose another cache: `{}`", another()),
        "cache-link" => format!(
            "remove that cache entry, or choose another cache: `{}`",
            another()
        ),
        "tmp-environment" => "point the temporary-directory variable (TMPDIR, TEMP or TMP) at a \
                              directory outside the repository, or unset it, then run the \
                              command again"
            .to_owned(),
        "no-tmp" => "set TMPDIR to a writable directory outside the repository and run the \
                     command again"
            .to_owned(),
        _ => return None,
    })
}

// ------------------------------------------------------------------ the table

/// Whether the failure's step goes through the withholding predicate, so that the caller must
/// compute the Workflow data facts for it.
pub fn needs_data(failure: Failure, args: &Args) -> bool {
    // What the row does: always asks, or only for a command that writes, or never.
    let writing = || writes_repository(args);
    let python = |error: &WorkflowError| error.is_a("OSError") && writing();
    let release = |error: &ReleaseError| match error {
        ReleaseError::Integrity(_) => writing(),
        ReleaseError::Python(error) => python(error),
    };
    match failure {
        Failure::NotAGitRepository
        | Failure::AlreadyManaged
        | Failure::NotManaged
        | Failure::UnknownProfile
        | Failure::Drift
        | Failure::Collision(_) => true,
        Failure::TargetNotFound | Failure::Containment(_) | Failure::NoStep => false,
        Failure::Installation(error) => match error {
            InstallationError::Corrupt(_) | InstallationError::UnsupportedSchema(_) => true,
            InstallationError::NotInstalled(_) => writing(),
            InstallationError::Python(error) => python(error),
        },
        Failure::Source(error) => match error {
            SourceError::NotPublished(_)
            | SourceError::Unavailable(_)
            | SourceError::Floor(_)
            | SourceError::Incompatible(_) => writing(),
            SourceError::Release(error) => release(error),
            SourceError::Discovery(_) => false,
        },
        Failure::Release(error) => release(error),
        Failure::Python(error) => python(error),
    }
}

/// The `next:` text for `failure`, or `None` when it has no step of its own.
pub fn next_step(failure: Failure, context: &Context) -> Option<String> {
    let python = |error: &WorkflowError| error.is_a("OSError").then(|| os_error(context));
    let release = |error: &ReleaseError| match error {
        ReleaseError::Integrity(error) => integrity(context, error),
        ReleaseError::Python(error) => python(error),
    };
    Some(match failure {
        Failure::TargetNotFound => target_not_found(context),
        Failure::NotAGitRepository => not_a_repository(context),
        Failure::AlreadyManaged => already_managed(context),
        Failure::NotManaged => bootstrap_step(context, "to install the Workflow there run", ""),
        Failure::UnknownProfile => unknown_profile(context),
        Failure::Drift => drift(context),
        Failure::Collision(collisions) => collision(context, collisions),
        Failure::Installation(error) => match error {
            InstallationError::Corrupt(_) => record_unreadable(context),
            InstallationError::UnsupportedSchema(error) if error.newer() => {
                format!("upgrade the Manager: {}", update_manager_page())
            }
            InstallationError::UnsupportedSchema(_) => record_unreadable(context),
            InstallationError::NotInstalled(_) => not_installed(context),
            InstallationError::Python(error) => return python(error),
        },
        Failure::Source(error) => match error {
            SourceError::NotPublished(error) => match error.kind {
                "none-pinned" => none_pinned(context),
                "unpinned" => unpinned(context),
                "not-a-version" => not_a_version(context, error.origin),
                _ => return None,
            },
            SourceError::Floor(error) => floor(context, error),
            SourceError::Incompatible(error) => incompatible(context, &error.needs),
            SourceError::Unavailable(error) => return unavailable(context, error),
            SourceError::Release(error) => return release(error),
            SourceError::Discovery(_) => return None,
        },
        Failure::Release(error) => return release(error),
        Failure::Containment(error) => return containment(context, error),
        Failure::Python(error) => return python(error),
        Failure::NoStep => return None,
    })
}
