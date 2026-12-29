//! What happened to a landing that was interrupted, and whether a clone has work that no commit has.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_is_dir, py_is_symlink, py_parent};
use workflow_platform::process::{Interrupted, Interrupts};

use super::range::range_commits;
use super::{runner, string, strings, Cause, Result, Runners, Steps, Stop};
use crate::codex_worker_sandbox::{check_nested, WorkerLayout};
use crate::gitrepo::{self, Basis, Runner, View, LANDING_CONFIG};
use crate::review::private_git_environ;
use crate::runtime::evidence;
use crate::usage::index;
use crate::value::Value;

/// What to do with the record of a job whose worker ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Recovery {
    /// The final `landing` block.
    pub landing: Value,
    /// Why the landing counts as refused; `None` when the job goes on.
    pub cause: Option<Cause>,
    /// Whether the caller deletes the landing ref.
    pub delete_ref: bool,
    /// Whether the caller removes the clone.
    pub remove_tree: bool,
    /// The path of the clone, when the record has one.
    pub clone: Option<String>,
    pub message: String,
}

/// The `clone` block of a record, as far as it could be read: any value may stand in it.
struct Clone {
    path: Value,
    branch: Value,
    base: Value,
}

/// Decides from the record of a job, whose blocks may be missing or malformed, and from the managed
/// repository what a landing did. Nothing is written. What cannot be read is a recovery with the cause
/// `landing_unreadable`; only a Ctrl-C is an error.
pub fn decide(
    managed_root: &Path,
    record: &Value,
    interrupts: &Interrupts,
) -> Result<Recovery, Interrupted> {
    decide_with(managed_root, record, &runner, interrupts)
}

/// [`decide`] with the runs of its commands as an argument.
pub fn decide_with(
    managed_root: &Path,
    record: &Value,
    runners: &Runners,
    interrupts: &Interrupts,
) -> Result<Recovery, Interrupted> {
    let mut clone = Clone {
        path: Value::None,
        branch: Value::None,
        base: Value::None,
    };
    judge(managed_root, record, runners, interrupts, &mut clone)
        .or_else(|stop| Ok(unreadable(clone, &stop.text()?)))
}

fn unreadable(clone: Clone, reason: &str) -> Recovery {
    let path = match clone.path {
        Value::Str(path) => Some(path),
        _ => None,
    };
    let message = format!("the branch could not be read: {reason}");
    let block = vec![
        ("outcome", string("refused")),
        ("cause", string(Cause::LandingUnreadable.name())),
        ("base", clone.base),
        ("tip", Value::None),
        ("commits", strings(&[])),
        ("branch", clone.branch),
        ("clone", path.clone().map_or(Value::None, Value::Str)),
        ("clone_kept", Value::Bool(true)),
        ("moved", Value::None),
        ("ref_left", Value::Bool(false)),
        ("dirty", strings(&[])),
        ("message", string(message.as_str())),
    ];
    Recovery {
        landing: Value::Dict(evidence(block)),
        cause: Some(Cause::LandingUnreadable),
        delete_ref: false,
        remove_tree: false,
        clone: path,
        message,
    }
}

fn malformed(message: impl Into<String>) -> Stop {
    WorkflowError::builtin("ValueError", message).into()
}

/// The text of a commit id in a record of an interrupted landing: 40 to 64 digits.
fn commit_id(value: Option<&Value>) -> Option<&str> {
    let is_digit = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    match value {
        Some(Value::Str(text)) if (40..=64).contains(&text.len()) => {
            text.bytes().all(is_digit).then_some(text)
        }
        _ => None,
    }
}

fn judge(
    root: &Path,
    record: &Value,
    runners: &Runners,
    interrupts: &Interrupts,
    clone: &mut Clone,
) -> Result<Recovery> {
    let worker = index(record, "codex_worker")?;
    let block = index(worker, "clone")?;
    *clone = Clone {
        path: index(block, "path")?.clone(),
        branch: index(block, "branch")?.clone(),
        base: index(block, "base")?.clone(),
    };
    let (Value::Str(path), Value::Str(branch), Some(base)) =
        (&clone.path, &clone.branch, commit_id(Some(&clone.base)))
    else {
        return Err(malformed("the clone block is malformed"));
    };
    if branch.is_empty() {
        return Err(malformed("the clone block is malformed"));
    }
    let block = match worker.get("landing") {
        None | Some(Value::None) => None,
        Some(block @ Value::Dict(_)) => Some(block),
        Some(_) => return Err(malformed("the landing block is malformed")),
    };
    // The tip that was to land; `None` when the landing had not begun.
    let mut intent = None;
    if let Some(block) = block {
        let outcome = block.get("outcome").unwrap_or(&Value::None);
        match outcome {
            // The Controller ended between this block and the end of the job.
            Value::Str(outcome) if matches!(outcome.as_str(), "landed" | "nothing") => {
                return Ok(Recovery {
                    landing: block.clone(),
                    cause: None,
                    delete_ref: false,
                    remove_tree: true,
                    clone: Some(path.clone()),
                    message: String::new(),
                });
            }
            Value::Str(outcome) if outcome == "started" => {
                intent = commit_id(block.get("tip"));
                let is_same = block.get("base") == Some(&clone.base)
                    && block.get("branch") == Some(&clone.branch);
                if intent.is_none() || !is_same {
                    return Err(malformed("the intent block is malformed"));
                }
            }
            other => {
                let outcome = other.py_repr()?;
                return Err(malformed(format!(
                    "the landing block's outcome is {outcome}"
                )));
            }
        }
    }
    let read = runners(&py_parent(Path::new(path)), false);
    let steps = Steps {
        runner: &*read,
        interrupts,
    };
    steps.check()?;
    let Some(commit) = steps.branch_commit(root, branch)? else {
        return Err(malformed(format!("the branch {branch} cannot be read")));
    };
    let delete_ref = record.get("job_id").is_some_and(Value::truthy);
    let final_block = |outcome: &str, cause: Option<Cause>, commits: &[String], moved: bool| {
        vec![
            ("outcome", string(outcome)),
            (
                "cause",
                cause.map_or(Value::None, |cause| string(cause.name())),
            ),
            ("base", string(base)),
            ("tip", intent.map_or(Value::None, string)),
            ("commits", strings(commits)),
            ("branch", string(branch.as_str())),
            ("clone_kept", Value::Bool(cause.is_some())),
            ("moved", Value::Bool(moved)),
            ("ref_left", Value::Bool(false)),
        ]
    };
    let refused = |cause: Cause, message: String, moved: bool, dirty: &[String]| {
        let mut block = final_block("refused", Some(cause), &[], moved);
        block.push(("dirty", strings(dirty)));
        block.push(("message", string(message.as_str())));
        Ok(Recovery {
            landing: Value::Dict(evidence(block)),
            cause: Some(cause),
            delete_ref,
            remove_tree: false,
            clone: Some(path.clone()),
            message,
        })
    };
    steps.check()?;
    if commit == base {
        let dirty = steps.changes(root)?;
        let (cause, message) = if intent.is_some() && !dirty.is_empty() {
            let message = "the merge was interrupted between its tree update and its ref update; \
                           nothing was repaired";
            (Cause::MergeLeftTreeDirty, message)
        } else {
            let message = "the landing was interrupted before the branch moved";
            (Cause::LandingInterrupted, message)
        };
        return refused(cause, message.to_owned(), false, &dirty);
    }
    let Some(tip) = intent.filter(|tip| *tip == commit) else {
        let message =
            format!("the managed branch is at {commit}, neither the base nor the intent's tip");
        return refused(Cause::LandingUnverified, message, true, &[]);
    };
    if let Some(reason) = steps.verify_move(root, tip, branch)? {
        return refused(Cause::LandingUnverified, reason, true, &[]);
    }
    let commits = range_commits(&steps, root, base, tip)?;
    let commits: Vec<String> = commits.into_iter().map(|(commit, _)| commit).collect();
    let mut block = final_block("landed", None, &commits, true);
    block.push(("dirty", strings(&[])));
    block.push(("recovered", Value::Bool(true)));
    Ok(Recovery {
        landing: Value::Dict(evidence(block)),
        cause: None,
        delete_ref,
        remove_tree: true,
        clone: Some(path.clone()),
        message: String::new(),
    })
}

/// The names of the folders that a look at a clone makes in the folder of the job. The clean-up of the job
/// removes one that is left.
const VIEW: &str = "clone-view";
const INDEX: &str = "clone-index";
const RULES: &str = "clone-rules";

/// The clone without its settings. A clone with another repository in it is refused: what is in that one
/// would not be told.
fn view_of(steps: &Steps, clone: &Path, folder: &Path) -> Result<(View, Basis)> {
    check_nested(clone)?;
    let basis = steps.run(|runner: &Runner| Basis::read(clone, LANDING_CONFIG, Some(runner)))?;
    Ok((View::new(&folder.join(VIEW), clone, &basis)?, basis))
}

fn landing_config() -> Vec<String> {
    LANDING_CONFIG.iter().map(ToString::to_string).collect()
}

/// Whether the clone has work that no commit has, so that it is kept after a landing: `path` and how many
/// `tracked` paths differ from `HEAD` and how many are `untracked`, not ignored. When it cannot be read,
/// both are `None` and `unreadable` says why. `None` for a clean clone, and where there is no clone.
///
/// The clone's configuration need not be checked before: its `git status` runs on a [`View`]. A clone with
/// another repository in it counts as one that cannot be read.
pub fn unfinished_work(
    clone: &Path,
    runtime_root: &Path,
    job_id: &str,
    interrupts: &Interrupts,
) -> Result<Option<Value>, Interrupted> {
    unfinished_work_with(clone, runtime_root, job_id, &runner, interrupts)
}

/// [`unfinished_work`] with the runs of its commands as an argument.
pub fn unfinished_work_with(
    clone: &Path,
    runtime_root: &Path,
    job_id: &str,
    runners: &Runners,
    interrupts: &Interrupts,
) -> Result<Option<Value>, Interrupted> {
    let found = |tracked: Value, untracked: Value, unreadable: Option<String>| {
        let mut block = vec![
            ("path", string(path_text(clone))),
            ("tracked", tracked),
            ("untracked", untracked),
        ];
        block.extend(unreadable.map(|reason| ("unreadable", Value::Str(reason))));
        Ok(Some(Value::Dict(evidence(block))))
    };
    let unreadable = |reason: String| found(Value::None, Value::None, Some(reason));
    if py_is_symlink(clone) {
        return unreadable("the clone path is a link".to_owned());
    }
    if !py_is_dir(clone) {
        return Ok(None);
    }
    let ceiling = WorkerLayout::new(runtime_root, OsStr::new(job_id)).base();
    let read = runners(&ceiling, false);
    let steps = Steps {
        runner: &*read,
        interrupts,
    };
    let counts = || {
        let (view, _) = view_of(&steps, clone, &ceiling)?;
        steps.run(|runner| {
            let on_view = |argv: &[OsString]| view.run(runner, argv);
            gitrepo::status_counts(clone, &landing_config(), Some(&on_view))
        })
    };
    match counts() {
        Ok((0, 0)) => Ok(None),
        Ok((tracked, untracked)) => {
            let count = |count: usize| Value::Int(count.to_string());
            found(count(tracked), count(untracked), None)
        }
        Err(stop) => unreadable(stop.text()?),
    }
}

/// Whether the clone holds something that neither the commits of the `landing` block nor
/// [`unfinished_work`] show, so that it is kept too: `path`, the `refs` at something other than what landed,
/// how many tracked paths the index does not watch (`unwatched`), how many others are `changed` although the
/// index says that they are not, and how many are `ignored` by a rule that the base does not have. When it
/// cannot be read, `unreadable` says why. `None` for a clone without any, and where there is no clone.
///
/// Besides, the folders that a tool marked as its own and only such a rule ignores: they do not count.
pub fn unseen_work_with(
    clone: &Path,
    runtime_root: &Path,
    job_id: &str,
    landing: &Value,
    runners: &Runners,
    interrupts: &Interrupts,
) -> Result<(Option<Value>, Vec<String>), Interrupted> {
    if !py_is_dir(clone) {
        return Ok((None, Vec::new()));
    }
    let ceiling = WorkerLayout::new(runtime_root, OsStr::new(job_id)).base();
    let read = runners(&ceiling, false);
    let steps = Steps {
        runner: &*read,
        interrupts,
    };
    let path = ("path", string(path_text(clone)));
    let (counts, tools) = match unseen_of(&steps, clone, &ceiling, landing) {
        Ok((None, tools)) => return Ok((None, tools)),
        Ok((Some(counts), tools)) => (counts, tools),
        Err(stop) => {
            let reason = ("unreadable", Value::Str(stop.text()?));
            (vec![reason], Vec::new())
        }
    };
    let block = std::iter::once(path).chain(counts).collect();
    Ok((Some(Value::Dict(evidence(block))), tools))
}

type Counts = Vec<(&'static str, Value)>;

fn unseen_of(
    steps: &Steps,
    clone: &Path,
    ceiling: &Path,
    landing: &Value,
) -> Result<(Option<Counts>, Vec<String>)> {
    let base = landing.get("base");
    // Without a tip there was nothing to land.
    let tip = landing.get("tip").filter(|tip| tip.truthy()).or(base);
    let (Some(Value::Str(base)), Some(Value::Str(tip)), Some(Value::Str(branch))) =
        (base, tip, landing.get("branch"))
    else {
        return Err(malformed("the landing block is malformed"));
    };
    let are_ids = [base, tip].into_iter().all(|id| gitrepo::is_object_id(id));
    if branch.is_empty() || !are_ids {
        return Err(malformed("the landing block is malformed"));
    }
    let (view, basis) = view_of(steps, clone, ceiling)?;
    let refs = steps.run(|runner| gitrepo::other_refs(clone, branch, base, tip, Some(runner)))?;
    let unwatched = steps.run(|runner| {
        let on_view = |argv: &[OsString]| view.run(runner, argv);
        gitrepo::unwatched_paths(clone, Some(&on_view))
    })?;
    let mut changed =
        steps.run(|runner| gitrepo::changed_paths(clone, &basis, &ceiling.join(INDEX), runner))?;
    let not_watched: BTreeSet<&OsString> = unwatched.iter().collect();
    changed.retain(|path| !not_watched.contains(path));
    let asker = gitrepo::input_runner(Some(private_git_environ(ceiling)), None);
    let ask = |argv: &[OsString], data: &[u8]| asker(argv, Some(data));
    let ignored = steps.run(|runner| {
        let on_view = |argv: &[OsString]| view.run(runner, argv);
        gitrepo::newly_ignored_paths(clone, base, &ceiling.join(RULES), &on_view, &ask)
    })?;
    let (ignored, tools) = gitrepo::without_tools(clone, &ignored);
    if refs.is_empty() && unwatched.is_empty() && changed.is_empty() && ignored == 0 {
        return Ok((None, tools));
    }
    let count = |count: usize| Value::Int(count.to_string());
    let found = vec![
        ("refs", strings(&refs)),
        ("unwatched", count(unwatched.len())),
        ("changed", count(changed.len())),
        ("ignored", count(ignored)),
    ];
    Ok((Some(found), tools))
}
