//! The step subcommands of the `workflow` binary, `workflow <noun> <verb>` (step 7, slice A2a):
//! the grammar, the repository root and the clock, the work item resolution, the envelope and the
//! exit status. `docs/protocol/step-conventions.md` is the specification; the parity oracle is
//! the Python reference step `rust/parity/tools/steps/step.py`, which this module matches byte
//! for byte. The steps themselves are [`crate::step_a2a`]'s (and a later slice's module, listed
//! in [`steps`]); the transaction runner and the commit writer are [`crate::step_txn`]'s.

use std::ffi::OsString;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::clock::Clock;
use crate::constants::DEFAULT_STATE_PATH;
use crate::errors::{is_workflow_class, Attr};
use crate::gate_policy_history::GpCache;
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_transitions_5b::head_sha_or_none;
use crate::pure_state::file_digests::state_file_digest;
use crate::pyfmt::dumps::dumps_indent2_sorted;
use crate::pyfmt::os::{path_text, py_is_dir, py_join};
use crate::pyfmt::{py_repr_str, py_repr_value, py_strip};
use crate::state_reader::load_json;
use crate::temp::TempRoot;
use crate::wferr::Error;

/// The step nouns of the grammar (A2-INV section 1.1). A noun no slice gave a verb yet is still
/// a noun: `workflow plan x` is a step call, refused as an unknown step.
pub const NOUNS: [&str; 14] = [
    "plan",
    "review",
    "bundle",
    "gate",
    "amendment",
    "checkpoint",
    "impl",
    "functional",
    "remediation",
    "accept",
    "pr",
    "policy",
    "legacy",
    "archive",
];

/// The global options, before the noun.
pub const GLOBALS: [&str; 2] = ["--repo-root", "--now"];

pub const EXIT_OK: i32 = 0;
pub const EXIT_INTERNAL: i32 = 1;
pub const EXIT_INVALID: i32 = 2;
pub const EXIT_REFUSED: i32 = 3;
pub const EXIT_AFTER_COMMIT: i32 = 4;

/// The message of a panic's `internal_error` envelope (the panic's own text is on stderr).
pub const PANIC_MESSAGE: &str = "panic: the workflow binary panicked (its message is on stderr)";

/// True when `word` is a step noun.
pub fn is_step_noun(word: &str) -> bool {
    NOUNS.contains(&word)
}

/// What the process writes and exits with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepOutcome {
    pub stdout: String,
    pub stderr: String,
    pub status: i32,
}

/// One option of a step.
#[derive(Debug, Clone, Copy)]
pub struct Opt {
    pub name: &'static str,
    pub required: bool,
    /// Repeatable: the values form a list.
    pub repeat: bool,
    /// The values the step admits; `None` admits any.
    pub choices: Option<&'static [&'static str]>,
    /// Admitted only when `--stage` is this value; any other call finds the option unknown.
    pub only_stage: Option<&'static str>,
}

impl Opt {
    pub const fn any(name: &'static str) -> Self {
        Opt {
            name,
            required: false,
            repeat: false,
            choices: None,
            only_stage: None,
        }
    }
    pub const fn required(name: &'static str, choices: &'static [&'static str]) -> Self {
        Opt {
            name,
            required: true,
            repeat: false,
            choices: Some(choices),
            only_stage: None,
        }
    }
    /// A required option that admits any value.
    pub const fn required_any(name: &'static str) -> Self {
        Opt {
            name,
            required: true,
            repeat: false,
            choices: None,
            only_stage: None,
        }
    }
    /// An optional option that admits only `choices`.
    pub const fn choice(name: &'static str, choices: &'static [&'static str]) -> Self {
        Opt {
            name,
            required: false,
            repeat: false,
            choices: Some(choices),
            only_stage: None,
        }
    }
    /// A repeatable option admitted only with `--stage <stage>`.
    pub const fn repeated_for_stage(name: &'static str, stage: &'static str) -> Self {
        Opt {
            name,
            required: false,
            repeat: true,
            choices: None,
            only_stage: Some(stage),
        }
    }
    pub const fn repeated(name: &'static str) -> Self {
        Opt {
            name,
            required: false,
            repeat: true,
            choices: None,
            only_stage: None,
        }
    }
}

/// The parsed options of one call, in argument order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opts {
    values: Vec<(&'static str, String)>,
}

impl Opts {
    /// The value of a single-valued option.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }
    /// Every value of a repeatable option, in order.
    pub fn all(&self, name: &str) -> Vec<String> {
        self.values
            .iter()
            .filter(|(n, _)| *n == name)
            .map(|(_, v)| v.clone())
            .collect()
    }
    fn has(&self, name: &str) -> bool {
        self.values.iter().any(|(n, _)| *n == name)
    }
}

/// A step's answer: the named result, its own fields, and the commit it made.
pub struct Done {
    pub result: &'static str,
    pub fields: Vec<(&'static str, Value)>,
    pub commit: Option<String>,
}

/// How a step stops short of a result.
#[derive(Debug)]
pub enum StepError {
    /// Exit 2: the call is malformed.
    Invalid(String),
    /// A refusal the step names (a class the frozen modules lack, or a frozen class with a message
    /// the step composes from a frozen reader's answer).
    Refusal(Box<Refused>),
    /// An exception a ported frozen function raised: exit 3 for a Workflow class, 1 otherwise.
    Raised(Error),
}

impl From<Error> for StepError {
    fn from(e: Error) -> Self {
        StepError::Raised(e)
    }
}

impl From<crate::git::GitError> for StepError {
    fn from(e: crate::git::GitError) -> Self {
        StepError::Raised(Error::from(e))
    }
}

impl From<crate::errors::WorkflowError> for StepError {
    fn from(e: crate::errors::WorkflowError) -> Self {
        StepError::Raised(Error::Workflow(e))
    }
}

/// A refusal a step names: the class or name, the message, the code and the evidence.
#[derive(Debug)]
pub struct Refused {
    pub name: String,
    pub message: String,
    pub code: Option<String>,
    pub evidence: Option<Value>,
}

/// A refusal named by the step, with a code and evidence.
pub fn refusal_with(
    name: &str,
    message: impl Into<String>,
    code: Option<String>,
    evidence: Option<Value>,
) -> StepError {
    StepError::Refusal(Box::new(Refused {
        name: name.to_owned(),
        message: message.into(),
        code,
        evidence,
    }))
}

/// A refusal named by the step.
pub fn refusal(name: &str, message: impl Into<String>) -> StepError {
    refusal_with(name, message, None, None)
}

/// The production seams a step runs with.
pub struct StepSeams<'a> {
    pub git: &'a dyn GitRunner,
    pub temp: &'a dyn TempRoot,
    pub clock: &'a dyn Clock,
    pub cache: &'a GpCache,
}

/// The run of one step.
pub struct Ctx<'a> {
    pub seams: &'a StepSeams<'a>,
    pub(crate) acceptance_forge: Option<crate::git_transitions_5f_policy::PrForge<'a>>,
    pub repo_root: PathBuf,
    pub now: String,
    pub opts: Opts,
    pub state: Value,
    pub work_item_id: String,
    pub work_item_source: &'static str,
}

impl Ctx<'_> {
    /// `state["work_items"][work_item_id]` (resolved, so present and an object).
    pub fn work_item(&self) -> &Value {
        &self.state["work_items"][self.work_item_id.as_str()]
    }
}

/// One step subcommand.
pub struct StepDef {
    pub noun: &'static str,
    pub verb: &'static str,
    pub options: &'static [Opt],
    /// Item-scoped: the work item is resolved before `run`.
    pub item: bool,
    pub run: fn(&mut Ctx<'_>) -> Result<Done, StepError>,
}

impl StepDef {
    pub fn name(&self) -> String {
        format!("{} {}", self.noun, self.verb)
    }
}

fn definitions() -> impl DoubleEndedIterator<Item = &'static StepDef> {
    crate::step_a2a::STEPS
        .iter()
        .chain(crate::step_a2b::STEPS.iter())
        .chain(crate::step_a2bii::STEPS.iter())
        .chain(crate::step_a2b2::STEPS.iter())
        .chain(crate::step_a2c::STEPS.iter())
        .chain(crate::step_a2d::STEPS.iter())
        .chain(crate::step_a2e::STEPS.iter())
        .chain(crate::step_a2f::STEPS.iter())
}

/// The effective definitions of this build, in registration order.
pub fn steps() -> Vec<&'static StepDef> {
    definitions()
        .filter(|definition| {
            find_step(definition.noun, definition.verb)
                .is_some_and(|winner| std::ptr::eq(*definition, winner))
        })
        .collect()
}

fn find_step(noun: &str, verb: &str) -> Option<&'static StepDef> {
    find_step_in(definitions(), noun, verb)
}

fn find_step_in<'a>(
    steps: impl DoubleEndedIterator<Item = &'a StepDef>,
    noun: &str,
    verb: &str,
) -> Option<&'a StepDef> {
    steps.rev().find(|s| s.noun == noun && s.verb == verb)
}

/// An invalid request: the message and the step found so far.
#[derive(Debug, PartialEq, Eq)]
pub struct Invalid {
    pub step: Option<String>,
    pub message: String,
}

/// The parsed call.
pub struct Call {
    pub step: &'static StepDef,
    pub repo_root: Option<String>,
    pub now: Option<String>,
    pub opts: Opts,
}

/// `key: value` on one line: a key of letters, digits and dashes starting with a letter, `": "`,
/// then a value with no line break and at least one character that is not whitespace (Python's
/// `[A-Za-z][A-Za-z0-9-]*: [^\r\n]*\S` as a full match).
pub fn attribution_ok(line: &str) -> bool {
    let Some((key, value)) = line.split_once(": ") else {
        return false;
    };
    let mut k = key.chars();
    let key_ok = matches!(k.next(), Some(c) if c.is_ascii_alphabetic())
        && k.all(|c| c.is_ascii_alphanumeric() || c == '-');
    // `\S` is the last character; `[^\r\n]*` before it.
    let value_ok = !value.contains(['\r', '\n'])
        && value
            .chars()
            .last()
            .is_some_and(|c| !crate::pyfmt::is_space(c));
    key_ok && value_ok
}

/// Parse the arguments after the program name (the dispatcher has seen a step noun in them).
pub fn parse(args: Vec<OsString>) -> Result<Call, Invalid> {
    let invalid = |step: Option<&StepDef>, message: String| Invalid {
        step: step.map(StepDef::name),
        message,
    };
    let mut argv = Vec::with_capacity(args.len());
    for (n, raw) in args.into_iter().enumerate() {
        match raw.into_string() {
            Ok(text) => argv.push(text),
            Err(_) => {
                return Err(invalid(
                    None,
                    format!(
                        "argument {} is not UTF-8 (refused: DIV-NONUTF8-ARGV)",
                        n + 1
                    ),
                ))
            }
        }
    }
    let mut i = 0;
    let (mut repo_root, mut now) = (None::<String>, None::<String>);
    while i < argv.len() && GLOBALS.contains(&argv[i].as_str()) {
        let opt = argv[i].clone();
        let slot = if opt == "--repo-root" {
            &mut repo_root
        } else {
            &mut now
        };
        if slot.is_some() {
            return Err(invalid(None, format!("option {opt} given twice")));
        }
        if i + 1 >= argv.len() {
            return Err(invalid(None, format!("option {opt} needs a value")));
        }
        *slot = Some(argv[i + 1].clone());
        i += 2;
    }
    let word = argv.get(i).cloned().unwrap_or_default();
    if !is_step_noun(&word) {
        return Err(invalid(
            None,
            format!("unknown step noun {}", py_repr_str(&word)),
        ));
    }
    i += 1;
    let Some(verb) = argv.get(i) else {
        return Err(invalid(
            None,
            format!("missing verb after {}", py_repr_str(&word)),
        ));
    };
    let Some(step) = find_step(&word, verb) else {
        return Err(invalid(
            None,
            format!("unknown step {}", py_repr_str(&format!("{word} {verb}"))),
        ));
    };
    i += 1;
    let mut opts = Opts::default();
    while i < argv.len() {
        let arg = &argv[i];
        if !arg.starts_with("--") {
            return Err(invalid(
                Some(step),
                format!("unexpected argument {}", py_repr_str(arg)),
            ));
        }
        if GLOBALS.contains(&arg.as_str()) {
            return Err(invalid(
                Some(step),
                format!("option {arg} goes before the step noun"),
            ));
        }
        let Some(spec) = step.options.iter().find(|o| o.name == arg) else {
            return Err(invalid(
                Some(step),
                format!("unknown option {}", py_repr_str(arg)),
            ));
        };
        if i + 1 >= argv.len() {
            return Err(invalid(Some(step), format!("option {arg} needs a value")));
        }
        if !spec.repeat && opts.has(spec.name) {
            return Err(invalid(Some(step), format!("option {arg} given twice")));
        }
        opts.values.push((spec.name, argv[i + 1].clone()));
        i += 2;
    }
    for spec in step.options {
        if let (Some(stage), true) = (spec.only_stage, opts.has(spec.name)) {
            if opts.get("--stage") != Some(stage) {
                return Err(invalid(
                    Some(step),
                    format!("unknown option {}", py_repr_str(spec.name)),
                ));
            }
        }
    }
    for spec in step.options {
        if spec.required && !opts.has(spec.name) {
            return Err(invalid(
                Some(step),
                format!("missing required option {}", spec.name),
            ));
        }
        if let (Some(choices), Some(value)) = (spec.choices, opts.get(spec.name)) {
            if !choices.contains(&value) {
                return Err(invalid(
                    Some(step),
                    format!(
                        "{} {} is not admitted by {}",
                        spec.name,
                        py_repr_str(value),
                        step.name()
                    ),
                ));
            }
        }
    }
    for line in opts.all("--attribution") {
        if !attribution_ok(&line) {
            return Err(invalid(
                Some(step),
                format!(
                    "--attribution {} is not one 'Key: value' line",
                    py_repr_str(&line)
                ),
            ));
        }
    }
    Ok(Call {
        step,
        repo_root,
        now,
        opts,
    })
}

/// The repository root: `--repo-root` resolved (`Path(arg).resolve()`, which must be a
/// directory), else `git rev-parse --show-toplevel` in the working directory.
fn repo_root_of(
    git: &dyn GitRunner,
    given: Option<&str>,
    cwd: Option<&Path>,
) -> Result<PathBuf, StepError> {
    if let Some(given) = given {
        let root = crate::protocol_cli::resolve_repo_root(Some(given), cwd)?;
        if !py_is_dir(&root) {
            return Err(StepError::Invalid(format!(
                "--repo-root {} is not a directory",
                path_text(&root)
            )));
        }
        return Ok(root);
    }
    let gone = || {
        Error::Workflow(crate::pyfmt::os::oserror(
            &std::io::Error::from_raw_os_error(2),
            None,
            None,
        ))
    };
    let cwd = cwd.ok_or_else(gone)?;
    let out = run_text(
        git,
        &["git", "rev-parse", "--show-toplevel"],
        cwd,
        GitEnv::Inherit,
    )?;
    Ok(PathBuf::from(py_strip(&out)))
}

/// Load the state and resolve the work item: `--work-item`, else `active_work_item_id`.
fn resolve_work_item(ctx: &mut Ctx<'_>) -> Result<(), StepError> {
    let path = py_join(&ctx.repo_root, Path::new(DEFAULT_STATE_PATH));
    let state = match load_json(&path)? {
        Some(v) if !v.is_null() => v,
        _ => {
            if path.exists() {
                return Err(refusal(
                    "StateMalformed",
                    format!(
                        "{DEFAULT_STATE_PATH} holds JSON null, not an object holding a work_items \
                         object; restore it from Git"
                    ),
                ));
            }
            return Err(refusal(
                "StateMissing",
                format!("{DEFAULT_STATE_PATH} does not exist"),
            ));
        }
    };
    let items_ok =
        matches!(&state, Value::Object(o) if matches!(o.get("work_items"), Some(Value::Object(_))));
    if !items_ok {
        return Err(refusal(
            "StateMalformed",
            format!("{DEFAULT_STATE_PATH} is not an object holding a work_items object"),
        ));
    }
    let (id, source) = match ctx
        .opts
        .get("--work-item")
        .or_else(|| ctx.opts.get("--parent"))
    {
        Some(given) => (given.to_owned(), "argument"),
        None => match state.get("active_work_item_id") {
            None | Some(Value::Null) => {
                return Err(refusal(
                    "WorkItemRequired",
                    format!(
                    "no --work-item was given and {DEFAULT_STATE_PATH} names no active work item"
                ),
                ))
            }
            Some(Value::String(s)) => (s.clone(), "active"),
            Some(other) => {
                return Err(refusal(
                    "StateMalformed",
                    format!(
                        "active_work_item_id is {}, not a work item id",
                        py_repr_value(other)
                    ),
                ))
            }
        },
    };
    match state["work_items"].get(&id) {
        None => return Err(refusal("UnknownWorkItem", id)),
        Some(Value::Object(_)) => {}
        Some(_) => {
            return Err(refusal(
                "StateMalformed",
                format!("work_items[{}] is not an object", py_repr_str(&id)),
            ))
        }
    }
    ctx.state = state;
    ctx.work_item_id = id;
    ctx.work_item_source = source;
    Ok(())
}

fn digest(repo_root: Option<&Path>) -> Option<String> {
    repo_root.and_then(|r| state_file_digest(r).ok().flatten())
}

fn render(body: Map<String, Value>) -> String {
    let text = dumps_indent2_sorted(&Value::Object(body))
        .expect("an envelope of strings, booleans and parsed JSON is writable");
    format!("{text}\n")
}

fn refusal_envelope(
    step: Option<String>,
    name: &str,
    message: &str,
    state_changed: bool,
    commit: Option<String>,
    code: Option<String>,
    evidence: Option<Value>,
) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("ok".into(), Value::Bool(false));
    body.insert("step".into(), step.map_or(Value::Null, Value::String));
    body.insert("refusal".into(), Value::String(name.to_owned()));
    body.insert("message".into(), Value::String(message.to_owned()));
    body.insert("state_changed".into(), Value::Bool(state_changed));
    body.insert("commit".into(), commit.map_or(Value::Null, Value::String));
    if let Some(code) = code {
        body.insert("code".into(), Value::String(code));
    }
    if let Some(evidence) = evidence {
        body.insert("evidence".into(), evidence);
    }
    body
}

fn invalid_outcome(step: Option<String>, message: &str) -> StepOutcome {
    StepOutcome {
        stdout: render(refusal_envelope(
            step,
            "invalid_request",
            message,
            false,
            None,
            None,
            None,
        )),
        stderr: format!("error: invalid_request: {message}\n"),
        status: EXIT_INVALID,
    }
}

/// `(name, message, code, status)` of an exception: a Workflow class is a named refusal (exit 3),
/// anything else (a builtin, `CalledProcessError`) an `internal_error` (exit 1).
fn classify(e: &Error) -> (String, String, Option<String>, i32) {
    let class = e.class_name().to_owned();
    if is_workflow_class(&class) {
        let code = match e.attr("code") {
            Some(Attr::Str(s)) => Some(s.clone()),
            _ => None,
        };
        (class, e.message(), code, EXIT_REFUSED)
    } else {
        (
            "internal_error".to_owned(),
            format!("{class}: {}", e.message()),
            None,
            EXIT_INTERNAL,
        )
    }
}

/// Run one step call: `args` are the arguments after the program name, `cwd` the working
/// directory (`None` when it was removed).
pub fn run(seams: &StepSeams<'_>, args: Vec<OsString>, cwd: Option<&Path>) -> StepOutcome {
    run_with_acceptance_forge(seams, args, cwd, None)
}

pub(crate) fn run_with_acceptance_forge<'a>(
    seams: &'a StepSeams<'a>,
    args: Vec<OsString>,
    cwd: Option<&Path>,
    acceptance_forge: Option<crate::git_transitions_5f_policy::PrForge<'a>>,
) -> StepOutcome {
    let call = match parse(args) {
        Ok(call) => call,
        Err(inv) => return invalid_outcome(inv.step, &inv.message),
    };
    let name = call.step.name();
    let mut repo_root: Option<PathBuf> = None;
    let mut head_before: Option<String> = None;
    let mut digest_before: Option<String> = None;
    let attempt = catch_unwind(AssertUnwindSafe(
        || -> Result<(Done, Ctx<'_>), StepError> {
            let root = repo_root_of(seams.git, call.repo_root.as_deref(), cwd)?;
            repo_root = Some(root.clone());
            head_before = head_sha_or_none(seams.git, Some(&root));
            digest_before = digest(Some(&root));
            let now = match call.now.as_deref() {
                Some(n) if !n.is_empty() => n.to_owned(),
                _ => seams.clock.utc_now_stamp(),
            };
            let mut ctx = Ctx {
                seams,
                acceptance_forge,
                repo_root: root,
                now,
                opts: call.opts.clone(),
                state: Value::Null,
                work_item_id: String::new(),
                work_item_source: "",
            };
            if call.step.item {
                resolve_work_item(&mut ctx)?;
            }
            let done = (call.step.run)(&mut ctx)?;
            Ok((done, ctx))
        },
    ));
    let after = |root: &Option<PathBuf>| {
        let head_after = head_sha_or_none(seams.git, root.as_deref());
        let moved = root.is_some() && head_after.is_some() && head_after != head_before;
        let changed = root.is_some() && digest(root.as_deref()) != digest_before;
        (if moved { head_after } else { None }, changed)
    };
    let failure = match attempt {
        Ok(Ok((done, ctx))) => {
            let mut body = Map::new();
            body.insert("ok".into(), Value::Bool(true));
            body.insert("step".into(), Value::String(name));
            body.insert("result".into(), Value::String(done.result.to_owned()));
            // a step that is not item-scoped may still name the item it acted on (the
            // argument), as the reference step sets `ctx.work_item_id`
            let named = call.step.item || !ctx.work_item_source.is_empty();
            body.insert(
                "work_item_id".into(),
                if named {
                    Value::String(ctx.work_item_id.clone())
                } else {
                    Value::Null
                },
            );
            body.insert(
                "work_item_source".into(),
                if named {
                    Value::String(ctx.work_item_source.to_owned())
                } else {
                    Value::Null
                },
            );
            body.insert(
                "state_changed".into(),
                Value::Bool(digest(repo_root.as_deref()) != digest_before),
            );
            body.insert(
                "commit".into(),
                done.commit.map_or(Value::Null, Value::String),
            );
            for (k, v) in done.fields {
                body.insert(k.to_owned(), v);
            }
            return StepOutcome {
                stdout: render(body),
                stderr: String::new(),
                status: EXIT_OK,
            };
        }
        Ok(Err(e)) => e,
        Err(_panic) => {
            let (commit, changed) = after(&repo_root);
            return StepOutcome {
                stdout: render(refusal_envelope(
                    Some(name),
                    "internal_error",
                    PANIC_MESSAGE,
                    changed,
                    commit,
                    None,
                    None,
                )),
                stderr: format!("error: internal_error: {PANIC_MESSAGE}\n"),
                status: EXIT_INTERNAL,
            };
        }
    };
    if let StepError::Invalid(message) = &failure {
        return invalid_outcome(Some(name), message);
    }
    let (commit, changed) = after(&repo_root);
    let (refused, message, code, evidence, mut status) = match failure {
        StepError::Refusal(r) => {
            let Refused {
                name,
                message,
                code,
                evidence,
            } = *r;
            (name, message, code, evidence, EXIT_REFUSED)
        }
        StepError::Raised(e) => {
            let (n, m, c, s) = classify(&e);
            (n, m, c, None, s)
        }
        StepError::Invalid(_) => unreachable!("handled above"),
    };
    if commit.is_some() && status == EXIT_REFUSED {
        status = EXIT_AFTER_COMMIT;
    }
    StepOutcome {
        stderr: format!("error: {refused}: {message}\n"),
        stdout: render(refusal_envelope(
            Some(name),
            &refused,
            &message,
            changed,
            commit,
            code,
            evidence,
        )),
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    fn inv(v: &[&str]) -> Invalid {
        match parse(os(v)) {
            Err(i) => i,
            Ok(call) => panic!("parsed: {}", call.step.name()),
        }
    }

    #[test]
    fn later_step_definition_overrides_an_earlier_one() {
        let earlier = &crate::step_a2a::STEPS[0];
        let later = StepDef {
            noun: earlier.noun,
            verb: earlier.verb,
            options: earlier.options,
            item: earlier.item,
            run: earlier.run,
        };
        let found =
            find_step_in([earlier, &later].into_iter(), earlier.noun, earlier.verb).unwrap();
        assert!(std::ptr::eq(found, &later));
    }

    #[test]
    fn only_a2e_overrides_a_registered_step() {
        let definitions: Vec<_> = definitions().collect();
        let duplicates: Vec<_> = definitions
            .iter()
            .enumerate()
            .filter(|(index, definition)| {
                definitions[index + 1..]
                    .iter()
                    .any(|later| later.noun == definition.noun && later.verb == definition.verb)
            })
            .map(|(_, definition)| (definition.noun, definition.verb))
            .collect();
        assert_eq!(duplicates, [crate::step_a2e::OVERRIDE]);
    }

    #[test]
    fn a_step_call_parses_its_globals_and_options() {
        let call = parse(os(&[
            "--repo-root",
            "r",
            "--now",
            "n",
            "gate",
            "satisfy",
            "--stage",
            "implementation",
            "--attribution",
            "A: b",
            "--attribution",
            "C-d: e f",
        ]))
        .unwrap();
        assert_eq!(call.step.name(), "gate satisfy");
        assert_eq!(call.repo_root.as_deref(), Some("r"));
        assert_eq!(call.now.as_deref(), Some("n"));
        assert_eq!(call.opts.get("--stage"), Some("implementation"));
        assert_eq!(call.opts.all("--attribution"), vec!["A: b", "C-d: e f"]);
    }

    #[test]
    fn the_grammar_refusals_name_the_step_once_it_is_known() {
        assert_eq!(
            inv(&["bundle", "bogus"]),
            Invalid {
                step: None,
                message: "unknown step 'bundle bogus'".into()
            }
        );
        assert_eq!(inv(&["gate"]).message, "missing verb after 'gate'");
        let i = inv(&[
            "gate",
            "check",
            "--stage",
            "implementation",
            "--stage",
            "plan",
        ]);
        assert_eq!(i.step.as_deref(), Some("gate check"));
        assert_eq!(i.message, "option --stage given twice");
        assert_eq!(
            inv(&["gate", "check"]).message,
            "missing required option --stage"
        );
        assert_eq!(
            inv(&["gate", "check", "--stage", "acceptance"]).message,
            "--stage 'acceptance' is not admitted by gate check"
        );
        assert_eq!(
            inv(&["gate", "check", "--stage=plan"]).message,
            "unknown option '--stage=plan'"
        );
        assert_eq!(
            inv(&["gate", "check", "plan"]).message,
            "unexpected argument 'plan'"
        );
        assert_eq!(
            inv(&["gate", "check", "--stage", "plan", "--now", "x"]).message,
            "option --now goes before the step noun"
        );
        assert_eq!(
            inv(&["--now", "a", "--now", "b", "gate", "check"]).message,
            "option --now given twice"
        );
        assert_eq!(
            inv(&["gate", "check", "--stage"]).message,
            "option --stage needs a value"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_argument_that_is_not_utf8_is_refused_by_position() {
        use std::os::unix::ffi::OsStringExt;
        let mut args = os(&["gate", "check", "--work-item"]);
        args.push(OsString::from_vec(b"w\xff".to_vec()));
        let Err(i) = parse(args) else {
            panic!("parsed")
        };
        assert_eq!(
            i.message,
            "argument 4 is not UTF-8 (refused: DIV-NONUTF8-ARGV)"
        );
    }

    #[test]
    fn attribution_lines_are_one_key_value_line() {
        for ok in [
            "Co-Authored-By: A <a@x>",
            "Claude-Session: x",
            "K: v w",
            "K9-: x",
            "K:  x",
        ] {
            assert!(attribution_ok(ok), "{ok}");
        }
        for bad in [
            "Co-Authored-By X",
            "Claude-Session: ",
            "Co Authored: x",
            "9K: x",
            "K: a\nWorkflow-Work-Item: wi",
            "K: a\r",
            ": x",
            "K:x",
            "K: x ",
        ] {
            assert!(!attribution_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_workflow_class_is_a_refusal_and_anything_else_internal() {
        let e = Error::workflow("BundleRejectedError", "m");
        assert_eq!(classify(&e).3, EXIT_REFUSED);
        let e = Error::builtin("KeyError", "'x'");
        assert_eq!(
            classify(&e),
            (
                "internal_error".into(),
                "KeyError: 'x'".into(),
                None,
                EXIT_INTERNAL
            )
        );
    }
}
