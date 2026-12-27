//! The checks before the first write to the managed repository.

use std::path::Path;

use super::surface::check_surface;
use super::{first_of, or_none, refused, shown_head, Cause, Refusal, Request, Result, Steps, Stop};
use crate::codex_worker_sandbox::{check_guard, guard_digest_like};
use crate::codex_worker_tree::{managed_hooks, runtime_is_inside, Prepared};
use crate::gitrepo;
use crate::review::ReviewError;
use crate::runtime::Raised;

/// The most commits that one landing brings.
pub const MAX_LANDED_COMMITS: usize = 200;

/// The commits of `base..tip`, oldest first, with the parents that each one names.
pub(super) fn range_commits(
    steps: &Steps,
    repo: &Path,
    base: &str,
    tip: &str,
) -> Result<Vec<(String, Vec<String>)>> {
    // One more than may land, so that too many are seen.
    let limit = MAX_LANDED_COMMITS as i64 + 1;
    steps.run(|runner| gitrepo::range_commits(repo, base, tip, limit, Some(runner)))
}

/// Refuses a clone whose `.git` changed otherwise than by commits, or that has another ref than its branch.
pub(super) fn check_clone(steps: &Steps, prepared: &Prepared) -> Result<()> {
    let (clone, guard) = (&prepared.path, &prepared.guard);
    steps.check()?;
    let guarded = guard_digest_like(clone, guard).and_then(|now| check_guard(guard, &now));
    guarded.map_err(|error| match error {
        ReviewError::Raised(Raised::Refusal(error)) => {
            let message = format!("the clone's .git changed during the run: {}", error.message);
            refused(Cause::CloneGitChanged, message)
        }
        other => other.into(),
    })?;
    let wanted = format!("refs/heads/{}", prepared.branch);
    let mut refs = steps.run(|runner| gitrepo::clone_refs(clone, Some(runner)))?;
    refs.retain(|name| *name != wanted);
    let head = steps.run(|runner| gitrepo::head_symref(clone, Some(runner)))?;
    if !refs.is_empty() || head.as_deref() != Some(wanted.as_str()) {
        let message = format!(
            "the clone holds a ref other than {wanted}, or HEAD is not that branch: refs {}, HEAD {}",
            first_of(&refs),
            or_none(head.as_deref())
        );
        return Err(refused(Cause::ExtraRefs, message));
    }
    Ok(())
}

/// Refuses a managed repository that is not as the Controller left it, that holds the Controller's own
/// files, or that defines a hook in its configuration.
pub(super) fn check_managed(steps: &Steps, request: &Request) -> Result<()> {
    let root = request.managed_root;
    let Prepared { branch, base, .. } = request.prepared;
    let head = steps.run(|runner| gitrepo::head_state(root, Some(runner), true))?;
    steps.check()?;
    let commit = steps.branch_commit(root, branch)?;
    if head.branch.as_ref() != Some(branch) || commit.as_ref() != Some(base) {
        let message = format!(
            "the managed branch {branch} is at {} (HEAD on {}), not at {base}",
            or_none(commit.as_deref()),
            shown_head(head.branch.as_deref())
        );
        return Err(refused(Cause::ManagedBranchMoved, message));
    }
    steps.check()?;
    let dirty = steps.changes(root)?;
    if !dirty.is_empty() {
        return Err(Stop::Refused(Refusal {
            cause: Cause::ManagedTreeNotClean,
            message: "the managed repository has uncommitted changes".to_owned(),
            moved: false,
            dirty,
        }));
    }
    if runtime_is_inside(request.runtime_root, root)? {
        let message = "the Controller's runtime root lies inside the managed repository";
        return Err(refused(Cause::RuntimeInsideManaged, message));
    }
    let hooks = steps.run(|runner| managed_hooks(root, Some(runner)))?;
    if !hooks.is_empty() {
        let hooks = first_of(&hooks);
        let message = format!("the managed repository defines a config hook: {hooks}");
        return Err(refused(Cause::ManagedHooksConfigured, message));
    }
    Ok(())
}

/// Refuses a range that is not a short line of ordinary commits on the base, and gives its commits, oldest
/// first. It is made in the clone and again in the managed repository.
pub(super) fn check_range(
    steps: &Steps,
    repo: &Path,
    tip: &str,
    request: &Request,
) -> Result<Vec<String>> {
    let base = request.prepared.base.as_str();
    if !steps.run(|runner| gitrepo::strict_descendant(repo, base, tip, Some(runner)))? {
        let message =
            format!("the clone's branch tip {tip} is not a descendant of the base {base}");
        return Err(refused(Cause::NotADescendant, message));
    }
    let mut commits = Vec::new();
    for (commit, parents) in range_commits(steps, repo, base, tip)? {
        let [parent] = <[String; 1]>::try_from(parents).map_err(|_| {
            let message =
                format!("the range holds a commit that does not have exactly one parent: {commit}");
            refused(Cause::MergeCommit, message)
        })?;
        commits.push((commit, parent));
    }
    if commits.len() > MAX_LANDED_COMMITS {
        let message = format!("the range holds more than {MAX_LANDED_COMMITS} commits");
        return Err(refused(Cause::TooManyCommits, message));
    }
    for (commit, parent) in &commits {
        let touches = steps
            .run(|runner| gitrepo::commit_touches_submodule(repo, commit, parent, Some(runner)))?;
        if touches {
            let message = format!("the commit {commit} adds or changes a submodule");
            return Err(refused(Cause::Submodule, message));
        }
    }
    if let Some(surface) = &request.surface {
        check_surface(steps, repo, base, tip, surface)?;
    }
    Ok(commits.into_iter().map(|(commit, _)| commit).collect())
}
