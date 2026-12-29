//! Port of `controller/generator_run.py`: runs the Workflow's own generator of a review bundle after a Codex
//! worker's files came back.
//!
//! The generator starts Python many times over the target's `scripts/` and copies files into the bundle, so a
//! worker could have put code where Python loads it, or a link where the generator copies. Three checks that
//! only read come first: the landed commits, the files of `scripts/` against the installation record, and
//! every path that the generator will copy. The last two are made again after the run. No generator starts
//! after a refusal, and a bundle that was made while the target changed is not trusted.

mod checks;

use std::ffi::OsString;
use std::path::Path;

use workflow_core::git::Timeout;
use workflow_core::pyfmt::os::path_text;
use workflow_core::pyfmt::py_strip;
use workflow_platform::process::Interrupts;

pub use checks::{check_copy_sources, check_landing, check_tree};

use crate::codex_review_role::{has_key_line, has_private_key};
use crate::errors::ControllerError;
use crate::gitrepo::GitRepoError;
use crate::protocol::NATIVE_EXECUTABLE_KEY;
use crate::review::snapshot::raised;
use crate::runtime::{self, Raised};
use crate::value::Value;
use crate::workflow_contract::{run_in_place, Context, InPlace, QueryError};

const GENERATOR: &str = "scripts/prepare-ai-review.sh";

/// How long a run may take.
pub const TIMEOUT: Timeout = Timeout::Float(600.0);
/// How much of the end of each stream is kept.
pub const TAIL_BYTES: usize = 4096;
const WITHHELD: &str = "(output withheld: it contained private-key armour)";

/// Why a run was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cause {
    /// The landed commits change `scripts/` or `.workflow-manager/`, or cannot be read.
    LandingTouched,
    ScriptModified,
    ForeignEntry,
    Unreadable,
    GeneratorNotManaged,
    GitNotIsolated,
    GeneratorFailed,
    GeneratorTimedOut,
    CopySourceUnsafe,
    /// A check that passed before the run does not pass after it.
    ChangedDuringRun,
}

pub const CAUSES: [Cause; 10] = [
    Cause::LandingTouched,
    Cause::ScriptModified,
    Cause::ForeignEntry,
    Cause::Unreadable,
    Cause::GeneratorNotManaged,
    Cause::GitNotIsolated,
    Cause::GeneratorFailed,
    Cause::GeneratorTimedOut,
    Cause::CopySourceUnsafe,
    Cause::ChangedDuringRun,
];

impl Cause {
    pub fn name(self) -> &'static str {
        match self {
            Cause::LandingTouched => "surface_landing_touched",
            Cause::ScriptModified => "surface_script_modified",
            Cause::ForeignEntry => "surface_foreign_entry",
            Cause::Unreadable => "surface_unreadable",
            Cause::GeneratorNotManaged => "generator_not_managed",
            Cause::GitNotIsolated => "git_not_isolated",
            Cause::GeneratorFailed => "generator_failed",
            Cause::GeneratorTimedOut => "generator_timed_out",
            Cause::CopySourceUnsafe => "copy_source_unsafe",
            Cause::ChangedDuringRun => "surface_changed_during_run",
        }
    }
}

/// What the generator makes the bundle for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Plan,
    /// After the changes for a review of the implementation.
    PostFix,
    Implementation,
}

impl Stage {
    pub const ALL: [Stage; 3] = [Stage::Plan, Stage::PostFix, Stage::Implementation];

    pub fn name(self) -> &'static str {
        match self {
            Stage::Plan => "plan",
            Stage::PostFix => "post-fix",
            Stage::Implementation => "implementation",
        }
    }
}

/// A refused run. The evidence ends with the cause and the detail.
#[derive(Clone, Debug)]
pub struct GeneratorRefused {
    pub cause: Cause,
    pub detail: String,
    pub evidence: Vec<(String, Value)>,
}

impl GeneratorRefused {
    /// The `code` of the Python class `GeneratorRefused`.
    pub const CODE: &'static str = "GeneratorRefused";

    fn new(cause: Cause, detail: impl Into<String>, evidence: Vec<(&str, Value)>) -> Self {
        let detail = detail.into();
        let mut evidence = runtime::evidence(evidence);
        evidence.push(("cause".to_owned(), text(cause.name())));
        evidence.push(("detail".to_owned(), text(detail.as_str())));
        GeneratorRefused {
            cause,
            detail,
            evidence,
        }
    }

    pub fn message(&self) -> String {
        format!("{}: {}", self.cause.name(), self.detail)
    }
}

/// Why there is no trusted bundle.
#[derive(Clone, Debug)]
pub enum GeneratorError {
    Refused(GeneratorRefused),
    /// Another Python exception.
    Raised(Raised),
    /// A Ctrl-C. A generator that ran has ended.
    Interrupted,
}

type Result<T> = std::result::Result<T, GeneratorError>;

impl From<GeneratorRefused> for GeneratorError {
    fn from(refusal: GeneratorRefused) -> Self {
        GeneratorError::Refused(refusal)
    }
}

impl From<Raised> for GeneratorError {
    fn from(error: Raised) -> Self {
        GeneratorError::Raised(error)
    }
}

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// Runs one Git step unless a Ctrl-C is pending; `refuse` makes the refusal of a Git command that failed. A
/// Ctrl-C reaches Git too, so when both are there it is why the step failed.
fn git_step<T>(
    interrupts: &Interrupts,
    step: impl FnOnce() -> std::result::Result<T, GitRepoError>,
    refuse: impl FnOnce(ControllerError) -> GeneratorRefused,
) -> Result<T> {
    let interrupted = || interrupts.check().map_err(|_| GeneratorError::Interrupted);
    interrupted()?;
    let error = match step() {
        Ok(answer) => return Ok(answer),
        Err(error) => error,
    };
    interrupted()?;
    Err(match error {
        GitRepoError::Refused(error) => refuse(error).into(),
        GitRepoError::Raised(error) => raised(error).into(),
    })
}

/// The commits that the worker's landing put on the managed branch.
#[derive(Clone, Copy, Debug)]
pub struct Landed<'a> {
    pub base: &'a str,
    /// `None` when nothing was landed.
    pub head: Option<&'a str>,
}

/// What the generator is run for.
#[derive(Clone, Copy)]
pub struct Generation<'a> {
    pub root: &'a Path,
    pub stage: Stage,
    pub base_commit: &'a str,
    pub work_item_id: &'a str,
    pub landed: Option<Landed<'a>>,
    pub timeout: Timeout,
    /// The job's tag: the generator and all that it starts have it from the start, so a run that outlives a
    /// killed Controller is found.
    pub ownership_tag: Option<&'a str>,
    pub interrupts: &'a Interrupts,
}

/// The ends of the streams of a run that every check passed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeneratorRun {
    pub returncode: i64,
    pub stdout_tail: String,
    pub stderr_tail: String,
}

/// Checks the target, runs the generator and checks the target again. `on_progress` gets `checked` and
/// `started` just before the start. A run that failed and also changed the target is reported as the change.
pub fn run(
    generation: &Generation,
    on_progress: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<GeneratorRun> {
    let Generation {
        root,
        stage,
        base_commit,
        work_item_id,
        interrupts,
        ..
    } = *generation;
    if let Some(landed) = generation.landed {
        check_landing(root, landed, interrupts)?;
    }
    check_tree(root)?;
    let has_executable = checks::managed_scripts(root)?.contains_key(NATIVE_EXECUTABLE_KEY);
    let executable = has_executable.then(|| root.join(NATIVE_EXECUTABLE_KEY));
    check_copy_sources(root, stage, base_commit, work_item_id, interrupts)?;
    on_progress("checked")?;
    on_progress("started")?;
    let mut context = Context::new(vec![
        ("release", text("managed")),
        ("query", text("the review bundle generator")),
        ("work_item_id", text(work_item_id)),
        ("cwd", text(path_text(root))),
        ("argv", Value::None),
        ("returncode", Value::None),
        ("stdout_tail", text("")),
        ("stderr_tail", text("")),
    ]);
    let argv: [OsString; 5] = [
        "bash".into(),
        root.join(GENERATOR).into(),
        base_commit.into(),
        stage.name().into(),
        work_item_id.into(),
    ];
    // As `check_tree` found it.
    let scripts = root.join("scripts");
    let options = InPlace {
        ownership_tag: generation.ownership_tag,
        executable_path: executable.as_deref(),
        module_dir: Some(&scripts),
    };
    let ran = run_in_place(
        root,
        &argv,
        generation.timeout,
        &mut context,
        options,
        interrupts,
    );
    let completed = match ran {
        Ok(completed) => completed,
        Err(QueryError::Refused(error)) => return Err(not_finished(&error, &context).into()),
        Err(QueryError::Raised(error)) => return Err(Raised::Exception(error).into()),
        Err(QueryError::Interrupted) => return Err(GeneratorError::Interrupted),
    };
    check_again(generation)?;
    let (stdout_tail, stderr_tail) = (tail(&completed.stdout), tail(&completed.stderr));
    let returncode = completed.returncode;
    if returncode != 0 {
        let said = if stderr_tail.is_empty() {
            &stdout_tail
        } else {
            &stderr_tail
        };
        let said = match last_chars(py_strip(said), 500) {
            "" => "(no output)",
            said => said,
        };
        let detail = format!("the generator exited {returncode}: {said}");
        let evidence = vec![
            ("returncode", Value::int(returncode)),
            ("stdout_tail", text(stdout_tail)),
            ("stderr_tail", text(stderr_tail)),
        ];
        return Err(GeneratorRefused::new(Cause::GeneratorFailed, detail, evidence).into());
    }
    Ok(GeneratorRun {
        returncode,
        stdout_tail,
        stderr_tail,
    })
}

/// The refusal for a generator that did not start, or did not end in time.
fn not_finished(error: &ControllerError, context: &Context) -> GeneratorRefused {
    let found = |name: &str| error.evidence.iter().find(|(key, _)| key == name);
    let reason = found("reason").map_or(Value::None, |(_, reason)| reason.clone());
    let cause = match &reason {
        Value::Str(reason) if reason == "query_git_not_isolated" => Cause::GitNotIsolated,
        Value::Str(reason) if reason == "query_timeout" => Cause::GeneratorTimedOut,
        _ => Cause::GeneratorFailed,
    };
    let kept = |name: &str| match found(name) {
        Some((_, Value::Str(kept))) => tail(kept.as_bytes()),
        _ => String::new(),
    };
    let (stdout, stderr) = match context.timed_out() {
        Some(output) => (tail(&output.stdout), tail(&output.stderr)),
        None => (kept("stdout_tail"), kept("stderr_tail")),
    };
    let evidence = vec![
        ("reason", reason),
        ("stdout_tail", text(stdout)),
        ("stderr_tail", text(stderr)),
    ];
    GeneratorRefused::new(cause, error.message.as_str(), evidence)
}

fn check_again(generation: &Generation) -> Result<()> {
    let Generation {
        root,
        stage,
        base_commit,
        work_item_id,
        interrupts,
        ..
    } = *generation;
    let checked = check_tree(root)
        .and_then(|()| check_copy_sources(root, stage, base_commit, work_item_id, interrupts));
    checked.map_err(|error| match error {
        GeneratorError::Refused(refusal) => {
            let cause = refusal.cause.name();
            let detail = format!(
                "after the generator ran, {cause}: {}; the bundle is not trusted and is left for the operator \
                 to remove",
                refusal.detail
            );
            let evidence = vec![
                ("was", text(cause)),
                ("was_detail", text(refusal.detail)),
            ];
            GeneratorRefused::new(Cause::ChangedDuringRun, detail, evidence).into()
        }
        other => other,
    })
}

/// The end of a stream, or a note when the stream may hold a private key: its first line anywhere, or its
/// last line in the part that is kept.
fn tail(data: &[u8]) -> String {
    let tail = &data[data.len().saturating_sub(TAIL_BYTES)..];
    if has_private_key(data) || has_key_line(tail, b"-----END") {
        return WITHHELD.to_owned();
    }
    String::from_utf8_lossy(tail).into_owned()
}

fn last_chars(text: &str, count: usize) -> &str {
    let start = text.char_indices().rev().nth(count - 1);
    start.map_or(text, |(at, _)| &text[at..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_output_is_cut() {
        assert_eq!(tail(&[b'x'; 10_000]).len(), TAIL_BYTES);
        assert_eq!(last_chars(&"\u{e9}".repeat(600), 500).chars().count(), 500);
    }
}
