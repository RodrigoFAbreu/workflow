//! The landing: the checks, the fetch, the checks of what was fetched, and the fast-forward.

use std::ffi::OsStr;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::py_strip;
use workflow_platform::process::{Interrupted, Interrupts};

use super::range::{check_clone, check_managed, check_range};
use super::{
    or_none, ref_left, refused, runner, string, strings, unverified, Cause, Refusal, Result,
    Runners, Steps, Stop, Surface,
};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::Prepared;
use crate::errors::ControllerError;
use crate::gitrepo::subprocess::also_when_interrupted;
use crate::gitrepo::{self, LANDING_REF_PREFIX};
use crate::review::{self, ReviewError};
use crate::runtime::evidence;
use crate::value::Value;

/// What Git says when the merge would replace an ignored file, or an ignored folder by a file.
const OVERWRITE_TEXTS: [&str; 2] = ["would be overwritten", "would lose untracked"];

/// One landing.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub managed_root: &'a Path,
    pub prepared: &'a Prepared,
    pub runtime_root: &'a Path,
    pub job_id: &'a str,
    /// Whether the launcher found the run not trustworthy.
    pub worker_breach: bool,
    /// For the implementer: what the range may change. `None` does not look at its content.
    pub surface: Option<Surface<'a>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Landed,
    /// The clone's branch is at the base.
    Nothing,
    Refused(Cause),
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Landed => "landed",
            Outcome::Nothing => "nothing",
            Outcome::Refused(_) => "refused",
        }
    }

    pub fn cause(self) -> Option<&'static str> {
        match self {
            Outcome::Landed => None,
            Outcome::Nothing => Some("nothing_to_land"),
            Outcome::Refused(cause) => Some(cause.name()),
        }
    }
}

/// How a landing ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Landing {
    pub outcome: Outcome,
    pub base: String,
    /// The tip that was checked; `None` before it was read.
    pub tip: Option<String>,
    pub branch: String,
    /// The commits of a branch that was moved.
    pub commits: Vec<String>,
    /// Whether the managed branch was moved, or may have been. A refusal can have it too.
    pub moved: bool,
    /// The managed paths that are changed.
    pub dirty: Vec<String>,
    pub message: String,
    /// The landing ref, when it could not be deleted.
    pub left_ref: Option<String>,
}

impl Landing {
    /// The final `landing` block of the job's record.
    pub fn to_value(&self, clone_kept: bool) -> Value {
        let optional = |text: Option<&str>| text.map_or(Value::None, string);
        let mut block = vec![
            ("outcome", string(self.outcome.name())),
            ("cause", optional(self.outcome.cause())),
            ("base", string(self.base.as_str())),
            ("tip", optional(self.tip.as_deref())),
            ("commits", strings(&self.commits)),
            ("branch", string(self.branch.as_str())),
            ("clone_kept", Value::Bool(clone_kept)),
            ("moved", Value::Bool(self.moved)),
            ("ref_left", Value::Bool(self.left_ref.is_some())),
            ("dirty", strings(&self.dirty)),
        ];
        if !self.message.is_empty() {
            block.push(("message", string(self.message.as_str())));
        }
        block.extend(self.left_ref.as_deref().map(|name| ("ref", string(name))));
        Value::Dict(evidence(block))
    }
}

/// Records that the landing of this tip begins.
pub type OnIntent<'a> = &'a mut dyn FnMut(&str) -> review::Result<()>;

/// Lands the commits of the clone, or refuses. A failure of Git is a refusal too, never an error.
///
/// `on_intent` gets the checked tip once, after every check and before the fetch, and not when there is
/// nothing to land.
///
/// A Ctrl-C is looked for before each step up to the merge. The merge is always followed by its
/// verification: when that succeeds the caller gets the result and sees the Ctrl-C at its own next check.
/// When Git fails of the Ctrl-C, also at the deletion of the ref, the caller gets that, and
/// [`super::recover`] tells what happened.
pub fn land(
    request: &Request,
    on_intent: OnIntent,
    interrupts: &Interrupts,
) -> review::Result<Landing> {
    land_with(request, on_intent, &runner, interrupts)
}

/// How far a landing got.
#[derive(Default)]
struct Progress {
    tip: Option<String>,
    commits: Vec<String>,
    /// Whether the fetch was begun, so that its ref is deleted.
    fetched: bool,
}

/// [`land`] with the runs of its commands as an argument.
pub fn land_with(
    request: &Request,
    on_intent: OnIntent,
    runners: &Runners,
    interrupts: &Interrupts,
) -> review::Result<Landing> {
    if request.surface.is_some_and(|it| it.work_item_id.is_empty()) {
        let message = "a landing surface needs the work item id";
        return Err(WorkflowError::builtin("ValueError", message).into());
    }
    let ceiling = WorkerLayout::new(request.runtime_root, OsStr::new(request.job_id)).base();
    let read = runners(&ceiling, false);
    let steps = Steps {
        runner: &*read,
        interrupts,
    };
    let fetch = runners(&ceiling, true);
    let fetch = Steps {
        runner: &*fetch,
        interrupts,
    };
    let mut progress = Progress::default();
    let ended = attempt(request, on_intent, &steps, &fetch, &mut progress);
    // Whatever ended the landing, also a Ctrl-C: nothing else needs the ref.
    let delete = || gitrepo::landing_delete_ref(request.managed_root, request.job_id, Some(&*read));
    let is_left = progress.fetched && also_when_interrupted(delete).is_err();
    if is_left {
        // A Ctrl-C can be why it failed. Then the recovery deletes the ref, which it does not do for a
        // landing that the record says has ended.
        let checked = interrupts.check();
        checked.map_err(|Interrupted| ReviewError::Interrupted)?;
    }
    let mut landing = Landing {
        outcome: Outcome::Nothing,
        base: request.prepared.base.clone(),
        tip: progress.tip,
        branch: request.prepared.branch.clone(),
        commits: Vec::new(),
        moved: false,
        dirty: Vec::new(),
        message: String::new(),
        left_ref: None,
    };
    match ended {
        Ok(outcome) => {
            landing.outcome = outcome;
            landing.moved = outcome == Outcome::Landed;
        }
        Err(Stop::Refused(refusal)) => {
            landing.outcome = Outcome::Refused(refusal.cause);
            landing.moved = refusal.moved;
            landing.dirty = refusal.dirty;
            landing.message = refusal.message;
        }
        Err(Stop::Git(error)) => {
            landing.outcome = Outcome::Refused(Cause::LandingError);
            landing.message = format!("an unexpected failure: {}", error.message);
        }
        Err(Stop::Raised(error)) => return Err(error.into()),
        Err(Stop::Interrupted) => return Err(ReviewError::Interrupted),
    }
    if landing.moved {
        landing.commits = progress.commits;
    }
    if is_left {
        let (name, message) = ref_left(&landing.message, request.job_id);
        (landing.left_ref, landing.message) = (Some(name), message);
    }
    Ok(landing)
}

fn attempt(
    request: &Request,
    on_intent: OnIntent,
    steps: &Steps,
    fetch: &Steps,
    progress: &mut Progress,
) -> Result<Outcome> {
    let Request {
        managed_root: root,
        prepared,
        job_id,
        ..
    } = *request;
    let Prepared {
        path: clone,
        branch,
        base,
        ..
    } = prepared;
    if request.worker_breach {
        let message = "the launcher judged the run untrustworthy (the .git guard, the nested \
                       repository scan or the Codex build failed after the run)";
        return Err(refused(Cause::SandboxBreach, message));
    }
    check_clone(steps, prepared)?;
    check_managed(steps, request)?;
    steps.check()?;
    let Some(tip) = steps.branch_commit(clone, branch)? else {
        let message = format!("the clone has no branch {branch}");
        return Err(refused(Cause::NotADescendant, message));
    };
    progress.tip = Some(tip.clone());
    if tip == *base {
        return Ok(Outcome::Nothing);
    }
    progress.commits = check_range(steps, clone, &tip, request)?;
    on_intent(&tip).map_err(|error| match error {
        ReviewError::Raised(error) => {
            let message = format!("the intent could not be recorded: {error}");
            refused(Cause::LandingError, message)
        }
        ReviewError::Interrupted => Stop::Interrupted,
    })?;
    steps.check()?;
    progress.fetched = true;
    let done =
        fetch.finish(|runner| gitrepo::landing_fetch(root, clone, branch, job_id, Some(runner)));
    done.map_err(|stop| {
        stop.or_refused(|error| {
            let message = format!("the fetch from the clone failed: {error}");
            refused(Cause::FetchFailed, message)
        })
    })?;
    let name = format!("{LANDING_REF_PREFIX}{job_id}");
    let fetched = steps.run(|runner| gitrepo::ref_commit(root, &name, Some(runner), true))?;
    if fetched.as_ref() != Some(&tip) {
        let message = format!(
            "the clone's branch moved between the checks and the fetch: {tip} was checked, {} was \
             fetched",
            or_none(fetched.as_deref())
        );
        return Err(refused(Cause::TipMoved, message));
    }
    // The objects of the clone are the worker's, and Git does not check that an object has the id that it
    // is read by. The managed repository has the real base, and the fetch checked every object that it
    // took, so this second check decides.
    progress.commits = check_range(steps, root, &tip, request)?;
    match steps.run(|runner| gitrepo::landing_merge(root, &tip, Some(runner))) {
        Ok(()) => verified(steps, root, &tip, branch)?,
        Err(Stop::Git(error)) => after_failed_merge(steps, request, &tip, &error)?,
        Err(stop) => return Err(stop),
    }
    Ok(Outcome::Landed)
}

fn verified(steps: &Steps, root: &Path, tip: &str, branch: &str) -> Result<()> {
    let reason = steps.verify_move(root, tip, branch)?;
    reason.map_or(Ok(()), |reason| Err(unverified(reason)))
}

/// Tells by the managed branch what a merge did that reported no success. It passes when the merge did its
/// work and only its report was lost.
fn after_failed_merge(
    steps: &Steps,
    request: &Request,
    tip: &str,
    failure: &ControllerError,
) -> Result<()> {
    let Prepared { branch, base, .. } = request.prepared;
    let (root, failed) = (request.managed_root, &failure.message);
    let commit = steps.branch_commit(root, branch).map_err(|stop| {
        stop.or_refused(|error| {
            unverified(format!(
                "the merge did not report success ({failed}) and the branch could not be read \
                 afterwards: {error}"
            ))
        })
    })?;
    if commit.as_deref() == Some(tip) {
        return verified(steps, root, tip, branch);
    }
    if commit.as_ref() != Some(base) {
        return Err(unverified(format!(
            "the managed branch is at {}, neither the base nor {tip}",
            or_none(commit.as_deref())
        )));
    }
    let dirty = steps.changes(root).map_err(|stop| {
        stop.or_refused(|error| {
            unverified(format!(
                "the merge failed ({failed}) and the managed tree could not be read afterwards: {error}"
            ))
        })
    })?;
    if !dirty.is_empty() {
        return Err(Stop::Refused(Refusal {
            cause: Cause::MergeLeftTreeDirty,
            message: format!(
                "the merge failed ({failed}) with the branch at the base and the managed tree changed; \
                 nothing was repaired"
            ),
            moved: false,
            dirty,
        }));
    }
    let fact = |name: &str| failure.evidence.iter().find(|(key, _)| key == name);
    let text = match fact("stderr") {
        Some((_, Value::Str(text))) if !text.is_empty() => text,
        _ => failed,
    };
    let is_refused = matches!(fact("exit_code"), Some((_, Value::Int(code))) if code == "1");
    if is_refused && OVERWRITE_TEXTS.iter().any(|part| text.contains(part)) {
        return Err(refused(
            Cause::WouldOverwriteIgnored,
            format!(
                "the range would overwrite an ignored file of the managed repository: {}",
                py_strip(text)
            ),
        ));
    }
    let message = format!("the merge failed with the branch at the base: {failed}");
    Err(refused(Cause::FastForwardFailed, message))
}
