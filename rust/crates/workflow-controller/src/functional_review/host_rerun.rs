//! The rerun on the host: the commands of a flow that the tester's sandbox could not run, in a private
//! clone of the head and inside a PID namespace. A flow passes only when each of its commands ended
//! with 0 and said so itself, through a marker that no checklist text has.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{
    mkdir_parents_exist_ok, path_text, py_join, py_normalize, py_realpath,
};
use workflow_core::pyfmt::{int_of_digits, is_decimal};
use workflow_platform::process::Interrupts;

use super::candidate::Candidate;
use super::checklist::Flow;
use super::documents::environment_entries;
use super::host_commands::{host_command_body, host_commands, HOST_RERUN_AREA};
use super::programs::{shown_error, which};
use super::results::{bounded_summary, sha256_bytes, Entry};
use super::sandbox::clone_candidate;
use super::{
    string, Result, ReviewError, NO_BLOCK_REASON, NO_SETUP_REASON, REASON_ENVIRONMENT,
    STATUS_FAILED, STATUS_PASSED, SYSTEM_PATH,
};
use crate::gitrepo::subprocess::Environment;
use crate::runtime::{self, evidence, random_hex, relative_to, Raised};
use crate::value::Value;

/// `Entry::rerun` of a flow that was run on the host.
pub const HOST_RERUN: &str = "host";
pub const HOST_SUMMARY_PREFIX: &str = "host rerun:";
pub const UNSHARE_FLAGS: [&str; 6] = [
    "--user",
    "--map-current-user",
    "--pid",
    "--fork",
    "--kill-child",
    "--mount-proc",
];
const NOT_RERUNNABLE: &str = "a command is not rerunnable";
/// The folders that the rerun makes for itself, below its own; the logs stay.
const REMOVED: [&str; 3] = ["clone", "origin.git", "home"];
/// How long the check of the launcher may take, whatever is left of the time.
const CHECK_SECONDS: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(30));

/// A program to run on the host, with its whole environment.
#[derive(Clone, Copy, Debug)]
pub struct HostCommand<'a> {
    pub argv: &'a [OsString],
    pub cwd: &'a Path,
    pub env: &'a Environment,
    pub timeout: Duration,
    /// Its standard input; nothing is there without one.
    pub stdin: Option<&'a str>,
}

/// How a program on the host ended.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Ran {
    /// Negative for a signal.
    pub exit_code: Option<i64>,
    pub timed_out: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Runs a program to its end or its time limit, and ends all that it left behind. An `OSError` or a
/// `SubprocessError` is a program that could not be run; any other error ends the rerun.
pub type RunOnHost<'a> = &'a dyn Fn(&HostCommand) -> Result<Ran>;
/// The state of the repository at a path, without the paths below it that are given.
pub type TakeSnapshot<'a> = &'a dyn Fn(&Path, &[PathBuf]) -> Result<Snapshot>;

/// What must not change in the real repository.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Snapshot {
    pub head: String,
    pub status: String,
    pub refs: String,
    pub config: Option<String>,
    pub feedback: Option<String>,
    pub state_identity: Option<String>,
    /// `None` for a file that is listed but not there.
    pub files: BTreeMap<String, Option<FileState>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileState {
    pub size: u64,
    /// `None` for what is not a readable regular file.
    pub digest: Option<String>,
}

impl Snapshot {
    /// The names of the facts that differ, then the files.
    pub fn differences(&self, after: &Snapshot) -> Vec<String> {
        let facts = [
            ("head", self.head != after.head),
            ("status", self.status != after.status),
            ("refs", self.refs != after.refs),
            ("config", self.config != after.config),
            ("feedback", self.feedback != after.feedback),
            (
                "state_identity",
                self.state_identity != after.state_identity,
            ),
        ];
        let facts = facts.into_iter().filter(|(_, differs)| *differs);
        let names: BTreeSet<&String> = self.files.keys().chain(after.files.keys()).collect();
        let files = names
            .into_iter()
            .filter(|name| self.files.get(*name) != after.files.get(*name));
        facts
            .map(|(name, _)| name.to_owned())
            .chain(files.map(|name| format!("file:{name}")))
            .collect()
    }
}

/// What a rerun is given besides the candidate and the results.
#[derive(Clone, Copy)]
pub struct HostRerun<'a> {
    /// The commands before each command; `None` when their block is not well formed.
    pub setup: Option<&'a [String]>,
    pub runtime_root: &'a Path,
    pub job_id: &'a str,
    /// For all commands together.
    pub timeout_seconds: u64,
    pub run: RunOnHost<'a>,
    pub snapshot: TakeSnapshot<'a>,
    /// The variable, and its value, by which `run` finds what a command left behind.
    pub ownership: (&'a str, &'a str),
}

/// What the rerun did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RerunReport {
    /// Per flow: its commands, its log and whether it passed, or why it was not run.
    pub flows: Vec<Value>,
    /// Whether the clone, its origin and the home are gone; `None` when they were not made or are kept.
    pub removed: Option<bool>,
    /// What changed in the real repository. Then no result is replaced.
    pub breach: Vec<String>,
    /// Why no flow could be run.
    pub unavailable: Option<String>,
    /// The folder that is kept after a breach.
    pub kept: Option<PathBuf>,
}

impl RerunReport {
    /// The report as a job's record holds it.
    pub fn as_value(&self) -> Value {
        let mut facts = vec![
            ("flows", Value::List(self.flows.clone())),
            ("removed", self.removed.map_or(Value::None, Value::Bool)),
            (
                "breach",
                Value::List(self.breach.iter().map(string).collect()),
            ),
            (
                "unavailable",
                self.unavailable.as_ref().map_or(Value::None, string),
            ),
        ];
        if let Some(kept) = &self.kept {
            facts.push(("kept", string(path_text(kept))));
        }
        Value::Dict(evidence(facts))
    }
}

/// Where the time and the markers come from.
#[derive(Clone, Copy)]
pub(crate) struct Sources<'a> {
    pub clock: &'a dyn Fn() -> Duration,
    pub nonce: &'a dyn Fn() -> Result<String, WorkflowError>,
}

/// The whole environment of a command: nothing of the operator's but `PATH`.
pub fn host_rerun_env(home: &Path, path: &OsStr, ownership: (&str, &str)) -> Environment {
    let below = |name: &str| py_join(home, Path::new(name)).into_os_string();
    let variables = [
        ("PATH", path.to_owned()),
        ("LANG", "C.UTF-8".into()),
        ("LC_ALL", "C.UTF-8".into()),
        ("HOME", py_normalize(home).into_os_string()),
        ("XDG_CONFIG_HOME", below(".config")),
        ("XDG_CACHE_HOME", below(".cache")),
        ("XDG_STATE_HOME", below(".local/state")),
        ("TMPDIR", below("tmp")),
        (ownership.0, ownership.1.into()),
    ];
    variables
        .into_iter()
        .map(|(name, value)| (name.into(), value))
        .collect()
}

/// The start of every command line: a PID namespace, so that a `kill -1` of a command reaches only the
/// rerun. No command is run without it; `None` when the host has no such program.
pub fn host_launcher() -> Result<Option<Vec<OsString>>, WorkflowError> {
    let flags = UNSHARE_FLAGS.map(OsString::from);
    Ok(which("unshare")?.map(|unshare| std::iter::once(unshare).chain(flags).collect()))
}

/// The start of a script: it reads the token of the run from standard input into a variable that is not
/// exported, and the commands get no input. So neither the command line nor the environment of the shell
/// shows the token.
pub const HOST_SCRIPT_START: &str = "IFS= read -r __ft2n; exec </dev/null; ";

/// The script for one command: [`HOST_SCRIPT_START`], the setup and the command, then the marker with the
/// token and the command's own status. A line that swallows what follows leaves no marker, which is a
/// failure.
pub fn host_script(setup: &[String], body: &str) -> String {
    let lines = setup.iter().map(String::as_str).chain([body]);
    let lines: Vec<&str> = lines.collect();
    format!(
        "{HOST_SCRIPT_START}{}; __ft2=$?; printf '\\n%s:%s\\n' \"$__ft2n\" \"$__ft2\"; exit \"$__ft2\"",
        lines.join("; ")
    )
}

/// The output without the marker's line, and the status of that line. No status unless there is exactly
/// one such line; what follows it is kept.
fn read_sentinel(stdout: &str, nonce: &str) -> Result<(String, Option<String>), WorkflowError> {
    let mark = format!("\n{nonce}:");
    let mut found = stdout.match_indices(&mark).filter_map(|(start, _)| {
        let digits = start + mark.len();
        let rest = &stdout[digits..];
        let length = rest.find(|c| !is_decimal(c))?;
        (length > 0 && rest[length..].starts_with('\n')).then_some((start, digits, digits + length))
    });
    let (Some((start, digits, end)), None) = (found.next(), found.next()) else {
        return Ok((stdout.to_owned(), None));
    };
    let status = int_of_digits(&stdout[digits..end])
        .map_err(|problem| WorkflowError::builtin("ValueError", problem))?;
    let rest = &stdout[end + 1..];
    Ok((format!("{}{rest}", &stdout[..start]), Some(status)))
}

/// `data.decode("utf-8", "backslashreplace")`
fn decoded(data: &[u8]) -> String {
    let mut text = String::with_capacity(data.len());
    for chunk in data.utf8_chunks() {
        text.push_str(chunk.valid());
        for byte in chunk.invalid() {
            text.push_str(&format!("\\x{byte:02x}"));
        }
    }
    text
}

fn status_text(status: Option<i64>, timed_out: bool) -> String {
    match status {
        _ if timed_out => "timeout".to_owned(),
        Some(status) => format!("exit {status}"),
        None => "exit None".to_owned(),
    }
}

/// `except (OSError, subprocess.SubprocessError) as exc`: the text of `exc`, and any other error as it
/// is.
fn not_run(error: ReviewError) -> Result<String> {
    match error {
        ReviewError::Raised(raised) if raised.is_a("OSError") || raised.is_a("SubprocessError") => {
            Ok(raised.to_string())
        }
        other => Err(other),
    }
}

/// The same, with a refusal of the Controller.
fn not_prepared(error: ReviewError) -> Result<String> {
    match error {
        ReviewError::Refused(refusal) => Ok(refusal.message),
        ReviewError::Raised(Raised::Refusal(refusal)) => Ok(refusal.message),
        other => not_run(other),
    }
}

/// One command that was run, or that the time did not reach.
struct Command<'a> {
    body: &'a str,
    status: Option<i64>,
    timed_out: bool,
    output: String,
    status_text: String,
    failed: bool,
}

impl Command<'_> {
    fn report(&self) -> Value {
        let status = self.status.map_or(Value::None, Value::int);
        Value::Dict(evidence(vec![
            ("command", string(self.body)),
            ("status", status),
            ("timed_out", Value::Bool(self.timed_out)),
            ("status_text", string(&self.status_text)),
            ("ok", Value::Bool(!self.failed)),
        ]))
    }
}

fn host_log(commands: &[Command]) -> Vec<u8> {
    let part = |c: &Command| format!("$ {}\n{}\n[{}]\n", c.body, c.output, c.status_text);
    commands.iter().map(part).collect::<String>().into_bytes()
}

/// A place to run commands in: the private clone.
struct Place<'a> {
    plan: &'a HostRerun<'a>,
    sources: Sources<'a>,
    launcher: Vec<OsString>,
    clone: PathBuf,
    env: Environment,
    deadline: Duration,
}

impl Place<'_> {
    fn left(&self) -> Duration {
        self.deadline.saturating_sub((self.sources.clock)())
    }

    fn sh(&self, script: &str, stdin: Option<&str>, timeout: Duration) -> Result<Ran> {
        let shell = ["/bin/sh", "-c", script].map(OsString::from);
        let argv: Vec<OsString> = self.launcher.iter().cloned().chain(shell).collect();
        (self.plan.run)(&HostCommand {
            argv: &argv,
            cwd: &self.clone,
            env: &self.env,
            timeout,
            stdin,
        })
    }

    /// Why the host does not run the launcher.
    fn launcher_refusal(&self) -> Result<Option<String>> {
        let (least, most) = CHECK_SECONDS;
        let ran = match self.sh("true", None, self.left().clamp(least, most)) {
            Ok(ran) => ran,
            Err(error) => {
                let problem = not_run(error)?;
                return Ok(Some(format!(
                    "the host refused the PID namespace launcher: {problem}"
                )));
            }
        };
        if !ran.timed_out && ran.exit_code == Some(0) {
            return Ok(None);
        }
        let mut detail = shown_error(&ran.stderr);
        if detail.is_empty() {
            detail = status_text(ran.exit_code, ran.timed_out);
        }
        Ok(Some(format!(
            "the host refused the PID namespace launcher (unshare): {detail}"
        )))
    }

    fn run<'b>(&self, setup: &[String], body: &'b str) -> Result<Command<'b>> {
        let nonce = (self.sources.nonce)()?;
        let script = host_script(setup, body);
        let left = self.left();
        let mut command = Command {
            body,
            status: None,
            timed_out: false,
            output: String::new(),
            status_text: String::new(),
            failed: true,
        };
        let mut said = None;
        if left.is_zero() {
            command.timed_out = true;
        } else {
            match self.sh(&script, Some(&format!("{nonce}\n")), left) {
                Err(error) => command.output = format!("could not be run: {}", not_run(error)?),
                Ok(ran) => {
                    (command.status, command.timed_out) = (ran.exit_code, ran.timed_out);
                    let (stdout, status) = read_sentinel(&decoded(&ran.stdout), &nonce)?;
                    said = status;
                    command.output = stdout + &decoded(&ran.stderr);
                }
            }
        }
        let passed =
            !command.timed_out && command.status == Some(0) && said.as_deref() == Some("0");
        command.failed = !passed;
        command.status_text = if command.failed && !command.timed_out && command.status == Some(0) {
            "no passing sentinel".to_owned()
        } else {
            status_text(command.status, command.timed_out)
        };
        Ok(command)
    }

    /// Runs the commands of a flow up to the first one that fails, and writes its log. Gives its new
    /// result and its part of the report.
    fn run_flow(&self, rel: &str, entry: &Entry, bodies: &[String]) -> Result<(Entry, Value)> {
        let setup = self.plan.setup.unwrap_or_default();
        let mut commands = Vec::new();
        for body in bodies {
            commands.push(self.run(setup, body)?);
            if commands.last().is_some_and(|command| command.failed) {
                break;
            }
        }
        let passed = commands.iter().all(|command| !command.failed);
        let content = host_log(&commands);
        let log_name = format!("{rel}/logs/{}.host.log", entry.flow_id);
        let log_path = runtime::write_bytes(self.plan.runtime_root, log_name, &content)?;
        let named = commands
            .iter()
            .map(|command| format!("`{}` {}", command.body, command.status_text));
        let named = named.collect::<Vec<_>>().join("; ");
        let report = Value::Dict(evidence(vec![
            ("flow_id", string(&entry.flow_id)),
            ("rerun", Value::Bool(true)),
            ("passed", Value::Bool(passed)),
            (
                "commands",
                Value::List(commands.iter().map(Command::report).collect()),
            ),
            ("log", string(path_text(&log_path))),
        ]));
        let (status, reason) = if passed {
            (STATUS_PASSED, None)
        } else {
            (STATUS_FAILED, Some(REASON_ENVIRONMENT.to_owned()))
        };
        let entry = Entry {
            flow_id: entry.flow_id.clone(),
            status: status.to_owned(),
            summary: bounded_summary(&format!("{HOST_SUMMARY_PREFIX} {named}")),
            reason,
            log_path,
            log_digest: sha256_bytes(&content),
            log_content: Some(content),
            rerun: Some(HOST_RERUN.to_owned()),
        };
        Ok((entry, report))
    }
}

/// The commands of a flow, or why it cannot be run.
fn flow_bodies(flow: Option<&Flow>, has_setup: bool) -> Result<Vec<String>, &'static str> {
    if !has_setup {
        return Err(NO_SETUP_REASON);
    }
    let commands = flow.map(host_commands).unwrap_or_default();
    if commands.is_empty() {
        return Err(NO_BLOCK_REASON);
    }
    let body = |command: &String| host_command_body(command).map(str::to_owned);
    let bodies: Option<Vec<String>> = commands.iter().map(body).collect();
    bodies.ok_or(NOT_RERUNNABLE)
}

/// Runs the flows whose result failed for the environment again, on the host, in a private clone of the
/// head. Gives all results, with those of the flows that were run replaced, and the report. A change of
/// the real repository meanwhile is a breach: no result is replaced and the clone is kept. Otherwise it
/// is removed, also after an error or a Ctrl-C.
pub fn host_rerun(
    candidate: &Candidate,
    flows: &[Flow],
    entries: &[Entry],
    plan: &HostRerun,
    interrupts: &Interrupts,
) -> Result<(Vec<Entry>, RerunReport)> {
    let start = Instant::now();
    let sources = Sources {
        clock: &|| start.elapsed(),
        nonce: &|| random_hex(16),
    };
    host_rerun_with(candidate, flows, entries, plan, sources, interrupts)
}

pub(crate) fn host_rerun_with(
    candidate: &Candidate,
    flows: &[Flow],
    entries: &[Entry],
    plan: &HostRerun,
    sources: Sources,
    interrupts: &Interrupts,
) -> Result<(Vec<Entry>, RerunReport)> {
    let by_flow: HashMap<&str, &Flow> = flows.iter().map(|f| (f.flow_id.as_str(), f)).collect();
    let mut report = RerunReport::default();
    let mut todo = Vec::new();
    for entry in environment_entries(entries) {
        let flow = by_flow.get(entry.flow_id.as_str()).copied();
        match flow_bodies(flow, plan.setup.is_some()) {
            Ok(bodies) => todo.push((entry, bodies)),
            Err(reason) => report.flows.push(Value::Dict(evidence(vec![
                ("flow_id", string(&entry.flow_id)),
                ("rerun", Value::Bool(false)),
                ("reason", string(reason)),
                ("passed", Value::Bool(false)),
            ]))),
        }
    }
    if todo.is_empty() {
        return Ok((entries.to_vec(), report));
    }
    let rel = format!("{HOST_RERUN_AREA}/{}", plan.job_id);
    let area = py_join(plan.runtime_root, Path::new(HOST_RERUN_AREA));
    let base = py_join(&area, Path::new(plan.job_id));
    runtime::assert_contained(plan.runtime_root, &base)?;
    let done = rerun(
        candidate,
        &todo,
        plan,
        sources,
        (&base, &rel),
        &mut report,
        interrupts,
    );
    if report.kept.is_none() {
        report.removed = Some(remove_host_rerun(plan.runtime_root, &rel)?);
    }
    let replaced = done?;
    let entry = |entry: &Entry| replaced.get(&entry.flow_id).unwrap_or(entry).clone();
    Ok((entries.iter().map(entry).collect(), report))
}

/// The results that the rerun replaces.
fn rerun(
    candidate: &Candidate,
    todo: &[(&Entry, Vec<String>)],
    plan: &HostRerun,
    sources: Sources,
    (base, rel): (&Path, &str),
    report: &mut RerunReport,
    interrupts: &Interrupts,
) -> Result<HashMap<String, Entry>> {
    let own = own_folder(plan.runtime_root, &candidate.repo_root)?;
    let below = |name: &str| py_join(base, Path::new(name));
    let (clone, home) = (below("clone"), below("home"));
    let prepare = || -> Result<Snapshot> {
        let before = (plan.snapshot)(&candidate.repo_root, &own)?;
        for name in [
            "",
            "home/tmp",
            "home/.config",
            "home/.cache",
            "home/.local/state",
            "logs",
        ] {
            mkdir_parents_exist_ok(&below(name))?;
        }
        clone_candidate(candidate, &clone, &below("origin.git"), interrupts)?;
        Ok(before)
    };
    let before = match prepare() {
        Ok(before) => before,
        Err(error) => {
            let problem = not_prepared(error)?;
            report.unavailable = Some(format!("no clone for the host rerun: {problem}"));
            return Ok(HashMap::new());
        }
    };
    let path = std::env::var_os("PATH").filter(|path| !path.is_empty());
    let path = path.unwrap_or_else(|| SYSTEM_PATH.into());
    let place = Place {
        plan,
        sources,
        launcher: host_launcher()?.unwrap_or_default(),
        env: host_rerun_env(&home, &path, plan.ownership),
        clone,
        deadline: (sources.clock)().saturating_add(Duration::from_secs(plan.timeout_seconds)),
    };
    let mut replaced = HashMap::new();
    report.unavailable = if place.launcher.is_empty() {
        Some("the host rerun needs unshare on PATH, which is not installed".to_owned())
    } else {
        place.launcher_refusal()?
    };
    if report.unavailable.is_none() {
        for (entry, bodies) in todo {
            let (entry, shown) = place.run_flow(rel, entry, bodies)?;
            report.flows.push(shown);
            replaced.insert(entry.flow_id.clone(), entry);
        }
    }
    // A Ctrl-C that came while the last command ended.
    interrupts.check().map_err(|_| ReviewError::Interrupted)?;
    let after = (plan.snapshot)(&candidate.repo_root, &own)?;
    report.breach = before.differences(&after);
    if !report.breach.is_empty() {
        report.kept = Some(base.to_owned());
        replaced.clear();
    }
    Ok(replaced)
}

/// The runtime root as a path below the repository, when it lies in it: its files are the Controller's.
fn own_folder(runtime_root: &Path, repo_root: &Path) -> Result<Vec<PathBuf>, WorkflowError> {
    let (root, repo) = (py_realpath(runtime_root)?, py_realpath(repo_root)?);
    let own = relative_to(&root, &repo).map(|own| py_normalize(&own));
    Ok(own.into_iter().collect())
}

/// Whether all of it is gone.
fn remove_host_rerun(runtime_root: &Path, rel: &str) -> Result<bool> {
    let mut removed = true;
    for name in REMOVED {
        match runtime::remove_tree(runtime_root, format!("{rel}/{name}"), &[]) {
            Err(error) if matches!(error, Raised::Refusal(_)) || error.is_a("OSError") => {
                removed = false;
            }
            done => done?,
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_counts_once_and_on_a_line_of_its_own() {
        let read = |text: &str| read_sentinel(text, "ab").unwrap();
        let status = |status: &str| Some(status.to_owned());
        assert_eq!(read("x\nab:0\n"), ("x".to_owned(), status("0")));
        assert_eq!(read("\nab:007\nend"), ("end".to_owned(), status("7")));
        // `\d` and `int` take every decimal digit.
        assert_eq!(read("\nab:\u{660}\n"), (String::new(), status("0")));
        for none in [
            "ab:0\n",
            "\nab:0",
            "\nab:\n",
            "\nab:0 \n",
            "\nab:0\r\n",
            "\nab:-1\n",
            "\nab:\u{b2}\n",
            "\nab:0\nab:0\n",
            "\nab:0\n\nab:1\n",
        ] {
            assert_eq!(read(none), (none.to_owned(), None), "{none:?}");
        }
        assert!(read_sentinel(&format!("\nab:{}\n", "0".repeat(4301)), "ab").is_err());
    }

    #[test]
    fn bytes_that_are_not_text_show_as_escapes() {
        assert_eq!(
            decoded(b"a\xff\xe2\x82b\xc3\xa9"),
            "a\\xff\\xe2\\x82b\u{e9}"
        );
    }
}
