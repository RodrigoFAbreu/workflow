//! The Git of a run. Every Git command that the run starts inherits [`environment`]: no hook,
//! filter, fsmonitor or signing program of the target starts, no transport is allowed, and the
//! index is a private copy unless the run asks for the real one.
//!
//! Switching a program off can change what Git answers. So a run is refused before it starts when
//! its Git would run a hook, an fsmonitor program or another repository's configuration. A filter
//! program cannot be foreseen: a probe stands in for it, and a run whose probe was started is
//! refused afterwards, whatever it answered.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs::{File, FileTimes, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{is_not_found, oserror_text, path_text, py_join, str_units};
use workflow_core::pyfmt::{int_of_digits, is_decimal, py_repr_code_points, py_strip};
use workflow_core::sys_access;
use workflow_platform::process::{Input, Interrupts, Place};

use super::{
    copy_failed, execute, last_line, path_value, printed_path, private_copy_failed, text, texts,
    timed_out, Completed, Context, Limit, QueryError, Res, Unfinished, PRIVATE_EXECUTABLE_VAR,
};
use crate::gitrepo::{script_environ, Environment};
use crate::runtime;
use crate::value::Value;

const PRIVATE_INDEX: &str = "index";
const O_NONBLOCK: i32 = 0o4000;

/// The settings of every Git command of a run. The signing program is one that fails.
pub const PINNED_CONFIG: &[(&str, &str)] = &[
    ("core.hookspath", "/dev/null"),
    ("core.fsmonitor", ""),
    ("core.splitindex", "false"),
    ("log.showsignature", "false"),
    ("commit.gpgsign", "false"),
    ("tag.gpgsign", "false"),
    ("gpg.program", "false"),
];
/// The scopes of the operator's own files. Every other scope is the target's.
const OPERATOR_SCOPES: [&[u8]; 3] = [b"system", b"global", b"command"];
/// What a query's Git can fire: only the index refresh of `git diff` fires a hook.
const QUERY_HOOK_EVENTS: [&str; 1] = ["post-index-change"];
/// What a `git commit` can fire, and the index change.
const COMMIT_HOOK_EVENTS: [&str; 6] = [
    "pre-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "post-index-change",
    "reference-transaction",
];
/// An older Git runs a boolean `core.fsmonitor` as the path of a program.
const BOOLEAN_FSMONITOR: (u64, u64) = (2, 36);
/// The probe finds the private directory in this variable, so that no byte of its path goes
/// through Git's `%` expansion of a filter command.
const FILTER_PROBE_ENV: &str = "WORKFLOW_CONTROLLER_QUERY_DIR";
const FILTER_PROBE_MARK: &str = "filter-ran-";

/// Bytes of Git's configuration. They are kept as they are, so that a name that is not UTF-8 is
/// switched off too.
type Bytes = Vec<u8>;

/// One entry of the configuration; the value is `None` for a key without `=`.
struct Entry {
    scope: Bytes,
    key: Bytes,
    value: Option<Bytes>,
}

/// `os.fsdecode(bytes)` inside a message. A byte that is not UTF-8 shows as U+FFFD.
fn shown(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `repr(os.fsdecode(bytes))`
fn repr(bytes: &[u8]) -> String {
    py_repr_code_points(&str_units(bytes))
}

fn os(bytes: &[u8]) -> OsString {
    OsString::from_vec(bytes.to_vec())
}

/// Refuses the run: its Git cannot be isolated. `ran`: it ran, and its answer is discarded.
fn refusal(
    context: &Context,
    facility: &str,
    detail: String,
    ran: bool,
    more: Vec<(&str, Value)>,
) -> QueryError {
    let outcome = if ran {
        "gave no answer the Controller may use"
    } else {
        "was not run"
    };
    let message = format!(
        "{} {outcome}: its Git cannot be isolated from the target ({detail})",
        context.query()
    );
    let mut evidence = vec![("facility", text(facility)), ("detail", text(detail))];
    evidence.extend(more);
    context
        .error(message, "query_git_not_isolated", evidence)
        .into()
}

fn not_isolated(
    context: &Context,
    facility: &str,
    detail: String,
    more: Vec<(&str, Value)>,
) -> QueryError {
    refusal(context, facility, detail, false, more)
}

/// The environment that the run gets, after every check that comes before it.
pub(super) fn environment(
    root: &Path,
    private_dir: &Path,
    context: &mut Context,
    limit: Limit,
    real_index: bool,
    interrupts: &Interrupts,
) -> Res<Environment> {
    let mut base = script_environ(root);
    base.insert("GIT_ALLOW_PROTOCOL".into(), "".into());
    base.insert(FILTER_PROBE_ENV.into(), private_dir.into());
    base.remove(OsStr::new(PRIVATE_EXECUTABLE_VAR));
    let run = Preflight {
        root,
        limit,
        interrupts,
    };
    let mut overrides: Vec<(Bytes, Bytes)> = PINNED_CONFIG
        .iter()
        .map(|(key, value)| (key.as_bytes().to_vec(), value.as_bytes().to_vec()))
        .collect();
    let mut pinned = with_config(&base, &overrides, context)?;
    let mut isolated = base.clone();
    if !real_index {
        let named = run.output(&["rev-parse", "--git-path", "index"], &pinned, context)?;
        copy_index(&py_join(root, &printed_path(&named)), private_dir, context)?;
        let index = private_dir.join(PRIVATE_INDEX).into_os_string();
        pinned.insert("GIT_INDEX_FILE".into(), index.clone());
        isolated.insert("GIT_INDEX_FILE".into(), index);
    }
    // What the Git of the target's Workflow reads, without the settings made here. The commands
    // that run under it read no index and fire no hook.
    let entries = run.config(&base, context)?;
    refuse_target_hook_commands(&entries, context)?;
    refuse_hooks_the_query_fires(&run, &base, &entries, context)?;
    refuse_fsmonitor_programs(&run, &base, &entries, context)?;
    refuse_populated_submodules(&run, &pinned, context)?;
    let refused = filters_with_programs(&entries);
    let names = refused.iter().map(|name| text(shown(name))).collect();
    context.set("refused_filters", Value::List(names));
    overrides.extend(named_overrides(&entries, &refused));
    if real_index {
        let events = COMMIT_HOOK_EVENTS.iter();
        overrides.extend(events.map(|event| hook_off(event.as_bytes())));
    }
    let env = with_config(&isolated, &overrides, context)?;
    let in_force: HashMap<Bytes, Entry> = run
        .config(&env, context)?
        .into_iter()
        .map(|entry| (entry.key.clone(), entry))
        .collect();
    for (key, value) in &overrides {
        let found = in_force.get(key);
        if found.is_some_and(|e| e.scope == b"command" && e.value.as_ref() == Some(value)) {
            continue;
        }
        let read = found.map_or("None".to_owned(), |e| {
            let value = e.value.as_deref().map_or("None".to_owned(), repr);
            format!("({}, {value})", repr(&e.scope))
        });
        let key = shown(key);
        let detail = format!(
            "Git does not apply the Controller's {key}={} (it reads {read}); Git 2.31 or later is \
             required",
            repr(value)
        );
        return Err(not_isolated(context, &key, detail, vec![]));
    }
    Ok(env)
}

/// Runs `git` in the target, in what is left of the run's time.
struct Preflight<'a> {
    root: &'a Path,
    limit: Limit,
    interrupts: &'a Interrupts,
}

impl Preflight<'_> {
    /// Whatever its exit status is.
    fn completed(&self, args: &[&str], env: &Environment, context: &Context) -> Res<Completed> {
        let argv: Vec<OsString> = std::iter::once("git")
            .chain(args.iter().copied())
            .map(OsString::from)
            .collect();
        let left = self.limit.remaining();
        let place = Place::TerminalGroup;
        let root = Some(self.root);
        let answer = execute(&argv, root, env, Input::Null, left, place, self.interrupts);
        answer.map_err(|error| match error {
            Unfinished::Interrupted => QueryError::Interrupted,
            Unfinished::TimedOut(output) => {
                let mut error = timed_out(context, self.limit, &output);
                super::set(&mut error.evidence, "git_argv", texts(&argv));
                error.into()
            }
            Unfinished::NotStarted(error) => {
                let problem = error.message();
                let detail = format!("git {} could not be started: {problem}", args.join(" "));
                not_isolated(context, "git", detail, vec![("git_argv", texts(&argv))])
            }
        })
    }

    /// Its standard output; any exit status but 0 refuses the run.
    fn output(&self, args: &[&str], env: &Environment, context: &Context) -> Res<Bytes> {
        let completed = self.completed(args, env, context)?;
        if completed.returncode == 0 {
            return Ok(completed.stdout);
        }
        let said = last_line(&completed.stderr);
        let said = if said.is_empty() {
            "(no output)"
        } else {
            &said
        };
        let detail = format!(
            "git {} exited {}: {said}",
            args.join(" "),
            completed.returncode
        );
        let argv: Vec<Value> = std::iter::once("git")
            .chain(args.iter().copied())
            .map(text)
            .collect();
        let more = vec![("git_argv", Value::List(argv))];
        Err(not_isolated(context, "git", detail, more))
    }

    /// Every entry that Git reads for the target, in its order: the last of a key counts.
    fn config(&self, env: &Environment, context: &Context) -> Res<Vec<Entry>> {
        let args = ["config", "--list", "--show-scope", "--includes", "-z"];
        let output = self.output(&args, env, context)?;
        let mut fields: Vec<&[u8]> = output.split(|b| *b == 0).collect();
        if fields.last().is_some_and(|field| field.is_empty()) {
            fields.pop();
        }
        let entry = |[scope, item]: &[&[u8]; 2]| {
            let (key, value) = match item.iter().position(|b| *b == b'\n') {
                Some(at) => (&item[..at], Some(item[at + 1..].to_vec())),
                None => (*item, None),
            };
            Entry {
                scope: scope.to_vec(),
                key: key.to_vec(),
                value,
            }
        };
        Ok(fields.as_chunks().0.iter().map(entry).collect())
    }

    /// The release that `git version` names, and its first two numbers: (0, 0) when it does not
    /// start with them.
    fn release(&self, env: &Environment, context: &Context) -> Res<(String, (u64, u64))> {
        let output = shown(&self.output(&["version"], env, context)?);
        let named = py_strip(&output);
        let release = named.strip_prefix("git version ").unwrap_or(named);
        let mut parts = release.split('.');
        let mut number = || {
            let part = parts.next().unwrap_or_default();
            let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| part.parse().unwrap_or(u64::MAX))
        };
        let version = number().zip(number()).unwrap_or((0, 0));
        Ok((release.to_owned(), version))
    }
}

/// `env` with `pairs` added after the `GIT_CONFIG_COUNT` entries that the operator already has.
fn with_config(env: &Environment, pairs: &[(Bytes, Bytes)], context: &Context) -> Res<Environment> {
    let name = OsStr::new("GIT_CONFIG_COUNT");
    let count = env.get(name).map_or(OsStr::new("0"), |count| count);
    let digits = count
        .to_str()
        .filter(|text| !text.is_empty() && text.chars().all(is_decimal));
    let Some(digits) = digits else {
        let count = repr(count.as_bytes());
        let detail = format!("the environment's GIT_CONFIG_COUNT {count} is not a count");
        return Err(not_isolated(context, "GIT_CONFIG_COUNT", detail, vec![]));
    };
    let start = int_of_digits(digits)
        .map_err(|e| QueryError::Raised(WorkflowError::builtin("ValueError", e)))?;
    // Git refuses a count over 32 bits, so one that is cut here gives its refusal, too.
    let mut next: u128 = start.parse().unwrap_or(u128::from(u64::MAX));
    let mut env = env.clone();
    for (key, value) in pairs {
        env.insert(format!("GIT_CONFIG_KEY_{next}").into(), os(key));
        env.insert(format!("GIT_CONFIG_VALUE_{next}").into(), os(value));
        next = next.saturating_add(1);
    }
    env.insert(name.into(), next.to_string().into());
    Ok(env)
}

/// Copy the target's index, with its own times: Git hashes a file again when it is not older than
/// the index, and a fresh copy would hide an edit made in the same clock tick. A target without
/// an index has none copied. The open does not wait, so a pipe in its place is refused.
fn copy_index(index: &Path, private_dir: &Path, context: &Context) -> Res<()> {
    let index_shown = path_text(index);
    let unreadable = |problem: String| {
        let detail = format!("the target's index {index_shown} cannot be read ({problem})");
        not_isolated(context, "index", detail, vec![])
    };
    let opened = OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(index);
    let mut file = match opened {
        Ok(file) => file,
        Err(e) if is_not_found(&e) => return Ok(()),
        Err(e) => return Err(unreadable(oserror_text(&e, Some(index), None))),
    };
    let on_fd = |e: io::Error| unreadable(oserror_text(&e, None, None));
    let status = file.metadata().map_err(on_fd)?;
    if status.is_dir() {
        // `os.fdopen` refuses it, and names the descriptor.
        let fd = file.as_raw_fd();
        return Err(unreadable(format!("[Errno 21] Is a directory: {fd}")));
    }
    if !status.is_file() {
        let detail = format!("the target's index {index_shown} is not a regular file");
        return Err(not_isolated(context, "index", detail, vec![]));
    }
    let mut data = Vec::new();
    file.read_to_end(&mut data).map_err(on_fd)?;
    let action = "write the private copy of the index";
    let copy = runtime::write_bytes(private_dir, PRIVATE_INDEX, &data)
        .map_err(|e| copy_failed(context, action, e))?;
    let times = status
        .accessed()
        .and_then(|read| Ok((read, status.modified()?)));
    times
        .map(|(read, written)| FileTimes::new().set_accessed(read).set_modified(written))
        .and_then(|times| File::open(&copy)?.set_times(times))
        .map_err(|e| private_copy_failed(context, action, &oserror_text(&e, Some(&copy), None)))
}

/// Section, subsection and variable of a key. The subsection may hold dots.
fn split_key(key: &[u8]) -> (&[u8], Option<&[u8]>, &[u8]) {
    let dot = |bytes: &[u8]| bytes.iter().position(|b| *b == b'.');
    let Some(first) = dot(key) else {
        return (key, None, b"");
    };
    let (section, rest) = (&key[..first], &key[first + 1..]);
    match rest.iter().rposition(|b| *b == b'.') {
        Some(last) => (section, Some(&rest[..last]), &rest[last + 1..]),
        None => (section, None, rest),
    }
}

/// The names in the order of Python's `sorted`, which compares characters.
fn sorted(names: impl IntoIterator<Item = Bytes>) -> Vec<Bytes> {
    let keyed: BTreeMap<Vec<u32>, Bytes> = names
        .into_iter()
        .map(|name| (str_units(&name), name))
        .collect();
    keyed.into_values().collect()
}

/// The filter drivers that have a program for hashing a file: the last value of `clean` or
/// `process` is not empty. A run never checks out, so `smudge` does not count.
fn filters_with_programs(entries: &[Entry]) -> Vec<Bytes> {
    let mut programs: HashMap<(&[u8], &[u8]), &Option<Bytes>> = HashMap::new();
    for entry in entries {
        if let (b"filter", Some(name), variable @ (b"process" | b"clean")) = split_key(&entry.key) {
            programs.insert((name, variable), &entry.value);
        }
    }
    let with_program = programs
        .into_iter()
        .filter(|(_, value)| value.as_deref() != Some(b""));
    sorted(with_program.map(|((name, _), _)| name.to_vec()))
}

fn hook_off(name: &[u8]) -> (Bytes, Bytes) {
    ([b"hook.", name, b".enabled"].concat(), b"false".to_vec())
}

/// Every filter driver without programs, which Git reads as no filter, and every configured hook
/// and event disabled. A driver of `refused` gets its probe as `process`, which Git prefers to
/// `clean`, and is required, so that Git fails with it.
fn named_overrides(entries: &[Entry], refused: &[Bytes]) -> Vec<(Bytes, Bytes)> {
    let mut filters = Vec::new();
    let mut hooks = Vec::new();
    for entry in entries {
        match split_key(&entry.key) {
            (b"filter", Some(name), _) => filters.push(name.to_vec()),
            (b"hook", Some(name), variable) => {
                hooks.push(name.to_vec());
                let event = entry.value.as_ref().filter(|value| !value.is_empty());
                hooks.extend(event.filter(|_| variable == b"event").cloned());
            }
            _ => {}
        }
    }
    let setting =
        |name: &[u8], variable: &str| [b"filter.", name, b".", variable.as_bytes()].concat();
    let mut overrides = Vec::new();
    for name in sorted(filters) {
        let probe = refused.iter().position(|refused| *refused == name);
        let probe = probe.map(filter_probe).unwrap_or_default();
        overrides.push((setting(&name, "process"), probe.into_bytes()));
        overrides.push((setting(&name, "clean"), Vec::new()));
        overrides.push((setting(&name, "smudge"), Vec::new()));
    }
    let required = |name: &Bytes| (setting(name, "required"), b"true".to_vec());
    overrides.extend(refused.iter().map(required));
    overrides.extend(sorted(hooks).iter().map(|name| hook_off(name)));
    overrides
}

/// Leaves a mark in the private directory and ends before Git's handshake, which then fails. The
/// name of the driver, which the configuration chooses, is not in the command.
fn filter_probe(position: usize) -> String {
    format!(": > \"${FILTER_PROBE_ENV}/{FILTER_PROBE_MARK}{position}\"; exit 1")
}

/// After the run: a mark means that Git would have run the program of a driver, so the answer may
/// not be Workflow's.
pub(super) fn refuse_filters_git_would_run(private_dir: &Path, context: &Context) -> Res<()> {
    let Some(Value::List(refused)) = context.get("refused_filters") else {
        return Ok(());
    };
    let mark = |position| private_dir.join(format!("{FILTER_PROBE_MARK}{position}"));
    let ran: Vec<Value> = refused
        .iter()
        .enumerate()
        .filter(|(position, _)| mark(*position).symlink_metadata().is_ok())
        .map(|(_, name)| name.clone())
        .collect();
    if ran.is_empty() {
        return Ok(());
    }
    let names: Result<Vec<String>, _> = ran.iter().map(Value::py_repr).collect();
    let drivers = names.map_err(QueryError::Raised)?.join(", ");
    let detail = format!(
        "its Git would run the program of the filter driver {drivers}, which a path it hashes \
         selects; the Controller runs none, and without it Git hashes other bytes than Workflow's"
    );
    let more = vec![("filters", Value::List(ran))];
    Err(refusal(context, "filter", detail, true, more))
}

fn refuse_target_hook_commands(entries: &[Entry], context: &Context) -> Res<()> {
    for entry in entries {
        let operators = OPERATOR_SCOPES.contains(&entry.scope.as_slice());
        if operators || !matches!(split_key(&entry.key), (b"hook", Some(_), b"command")) {
            continue;
        }
        let (key, scope) = (shown(&entry.key), shown(&entry.scope));
        let detail = format!(
            "the target's own Git configuration ({scope}) defines the hook command {key}, which the \
             Controller cannot switch off in every Git release"
        );
        let more = vec![("scope", text(scope))];
        return Err(not_isolated(context, &key, detail, more));
    }
    Ok(())
}

/// A hook that Git would run during the query: an executable file in the hooks directory, or one
/// that a configuration file sets for the event.
fn refuse_hooks_the_query_fires(
    run: &Preflight,
    env: &Environment,
    entries: &[Entry],
    context: &Context,
) -> Res<()> {
    let hooks = run.output(&["rev-parse", "--git-path", "hooks"], env, context)?;
    let hooks = py_join(run.root, &printed_path(&hooks));
    for event in QUERY_HOOK_EVENTS {
        let path = py_join(&hooks, Path::new(event));
        if !sys_access::executable(&path).map_err(QueryError::Raised)? {
            continue;
        }
        let detail = format!(
            "the hook {} would run on {event} during the query, and the Controller cannot know what \
             it changes",
            repr(path.as_os_str().as_bytes())
        );
        let more = vec![("event", text(event)), ("path", path_value(&path))];
        return Err(not_isolated(context, "hook", detail, more));
    }
    for entry in entries {
        let (b"hook", Some(name), b"event") = split_key(&entry.key) else {
            continue;
        };
        let events = QUERY_HOOK_EVENTS.iter();
        let mut fired = events.filter(|event| entry.value.as_deref() == Some(event.as_bytes()));
        let Some(event) = fired.next() else {
            continue;
        };
        let scope = shown(&entry.scope);
        let detail = format!(
            "the Git configuration ({scope}) sets the hook {} to run on {event} during the query, \
             and the Controller cannot know what it changes",
            repr(name)
        );
        let more = vec![("scope", text(scope)), ("event", text(*event))];
        return Err(not_isolated(context, &shown(&entry.key), detail, more));
    }
    Ok(())
}

/// An fsmonitor program decides which files Git looks at. Git itself says what a boolean is:
/// `git config --type=bool` exits 0 for one and 1 for an unset key.
fn refuse_fsmonitor_programs(
    run: &Preflight,
    env: &Environment,
    entries: &[Entry],
    context: &Context,
) -> Res<()> {
    let args = ["config", "--type=bool", "--get", "core.fsmonitor"];
    let completed = run.completed(&args, env, context)?;
    let last = entries.iter().rev().find(|e| e.key == b"core.fsmonitor");
    let value = last.map_or(Some(&b""[..]), |entry| entry.value.as_deref());
    let program_value = |program: Option<&[u8]>| program.map_or(Value::None, |p| text(shown(p)));
    let program_repr = |program: Option<&[u8]>| program.map_or("None".to_owned(), repr);
    if completed.returncode == 0 {
        if value == Some(b"") {
            return Ok(());
        }
        let (release, version) = run.release(env, context)?;
        if version >= BOOLEAN_FSMONITOR {
            return Ok(());
        }
        let detail = match value {
            None => format!(
                "core.fsmonitor is set without a value, which Git {release} cannot read (Git reads a \
                 boolean there from 2.36 on), so Workflow's Git fails where the Controller's would \
                 not"
            ),
            Some(value) => format!(
                "core.fsmonitor {0} is a boolean from Git 2.36 on, but Git {release} runs it as the \
                 fsmonitor program {0} during the query, and the Controller cannot know what it \
                 reports or changes",
                repr(value)
            ),
        };
        let more = vec![
            ("program", program_value(value)),
            ("git_release", text(release)),
        ];
        return Err(not_isolated(context, "fsmonitor", detail, more));
    }
    let named_by_env = env.get(OsStr::new("GIT_TEST_FSMONITOR"));
    let (program, source) = if completed.returncode == 1 {
        match named_by_env.filter(|program| !program.is_empty()) {
            None => return Ok(()),
            Some(program) => (
                Some(program.as_bytes()),
                "the environment's GIT_TEST_FSMONITOR".to_owned(),
            ),
        }
    } else {
        let said = last_line(&completed.stderr);
        let said = if said.is_empty() { "no output" } else { &said };
        let source = format!("core.fsmonitor, which Git reads as no boolean ({said}),");
        (value, source)
    };
    let detail = format!(
        "{source} names the fsmonitor program {}, which Workflow's Git would run during the query, \
         and the Controller cannot know what it reports or changes",
        program_repr(program)
    );
    let more = vec![("program", program_value(program))];
    Err(not_isolated(context, "fsmonitor", detail, more))
}

/// `git diff` would run Git in a submodule that is checked out, under its own configuration.
fn refuse_populated_submodules(run: &Preflight, env: &Environment, context: &Context) -> Res<()> {
    let listed = run.output(&["ls-files", "--stage", "-z"], env, context)?;
    for record in listed.split(|b| *b == 0) {
        if !record.starts_with(b"160000 ") {
            continue;
        }
        let tab = record.iter().position(|b| *b == b'\t');
        let path = tab.map_or(&b""[..], |at| &record[at + 1..]);
        let folder = py_join(run.root, Path::new(OsStr::from_bytes(path)));
        if folder.join(".git").symlink_metadata().is_err() {
            continue;
        }
        let detail = format!(
            "the target has a populated submodule at {}, whose own Git configuration a query's Git \
             would read",
            repr(path)
        );
        let more = vec![("path", text(shown(path)))];
        return Err(not_isolated(context, "submodule", detail, more));
    }
    Ok(())
}
