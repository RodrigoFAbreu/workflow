//! The bind of a work item to a new branch, and what follows a bind that was interrupted.
//!
//! `BRANCH_PLANNED` is recorded before the branch is made and `BRANCH_BOUND` after `HEAD` is on it,
//! so a stop in between is seen and completed, never repeated over a branch of somebody else.

use workflow_core::pyfmt::py_lower;

use super::*;

/// The preconditions of a bind of `work_item_id` at the trunk's `tip` that fail.
fn bind_problems(
    ctx: &Context,
    work_item_id: &str,
    entry: Option<&Value>,
    tip: &str,
) -> Res<Vec<String>> {
    let Some(entry) = entry else {
        return Ok(vec![format!(
            "the working tree's {STATE_REL_PATH} has no entry for {work_item_id}"
        )]);
    };
    let mut problems = Vec::new();
    let phase = entry.get("phase");
    if !matches!(phase, Some(Value::Str(phase)) if PLAN_STAGE_PHASES.contains(&phase.as_str())) {
        problems.push(format!(
            "{work_item_id} is in {}, not a plan-stage phase",
            shown(phase)?
        ));
    }
    if !matches!(entry.get("plan_approval"), None | Some(Value::None)) {
        problems.push(format!(
            "{work_item_id}'s plan is already approved (the plan approval commit is on the trunk; \
             the Controller never moves it -- recover by hand)"
        ));
    }
    if !base_is_below(ctx, entry, tip)? {
        problems.push(format!(
            "{work_item_id}'s base_commit {} is not an ancestor of the trunk tip {tip}",
            shown(entry.get("base_commit"))?
        ));
    }
    Ok(problems)
}

/// Whether the work item's `base_commit` is a commit here and an ancestor of `commit`.
pub(super) fn base_is_below(ctx: &Context, entry: &Value, commit: &str) -> Res<bool> {
    let Some(Value::Str(base)) = entry.get("base_commit") else {
        return Ok(false);
    };
    Ok(
        gitrepo::ref_commit(&ctx.repo_root, base, ctx.git(), false)?.is_some()
            && ancestor(ctx, base, commit)?,
    )
}

/// `str(common_dir(repo_root).resolve())`.
fn canonical_common_dir(ctx: &Context) -> Res<String> {
    let common = gitrepo::common_dir(&ctx.repo_root, ctx.git())?;
    Ok(path_text(&py_realpath(&common)?))
}

/// How this repository differs from the one that `record` was made in.
fn repository_mismatch(ctx: &Context, record: &Value) -> Res<Vec<String>> {
    let repository = item(record, "repository")?;
    let mut problems = Vec::new();
    let common = canonical_common_dir(ctx)?;
    let recorded = item(repository, "common_dir")?;
    if *recorded != string(&common) {
        problems.push(format!(
            "common directory: recorded {}, observed {common}",
            shown(Some(recorded))?
        ));
    }
    let remote = text(repository, "remote")?;
    let url = gitrepo::remote_url(&ctx.repo_root, remote, ctx.git())?;
    let shown_url = or_none(url.as_deref());
    if let Some(observed) = forge_repository_of(url.as_deref()) {
        let recorded = text(repository, "forge_repository")?;
        if py_lower(&observed) != py_lower(recorded) {
            problems.push(format!(
                "forge repository: recorded {recorded}, observed {observed} ({remote} is \
                 {shown_url})"
            ));
        }
    } else {
        let recorded = repository.get("remote_url");
        if *recorded.unwrap_or(&Value::None) != optional(url.as_deref()) {
            problems.push(format!(
                "{remote} URL: recorded {}, observed {shown_url}",
                shown(recorded)?
            ));
        }
    }
    Ok(problems)
}

/// The refusal of a planned binding whose repository is another one now.
fn planned_elsewhere(
    ctx: &Context,
    record: &Value,
    head: &HeadState,
    mismatch: Vec<String>,
) -> Res<BranchError> {
    let work_item_id = text(record, "work_item_id")?;
    let repository = item(record, "repository")?;
    let mut exits = vec![format!(
        "restore {}'s URL to the recorded forge repository {}",
        text(repository, "remote")?,
        text(repository, "forge_repository")?
    )];
    let can_abandon = match abandon_problems(ctx, record, head) {
        Ok(problems) => problems.is_empty(),
        // The other remote may not answer: the exit is not offered then.
        Err(GitRepoError::Refused(error)) if error.kind.is_a(ErrorKind::GitOperationError) => false,
        Err(error) => return Err(error),
    };
    if can_abandon {
        exits.push(cli(work_item_id, ABANDON, &ctx.repo_root));
    }
    let message = format!(
        "the {} binding of {work_item_id} was planned in another repository: {}.",
        text(record, "branch")?,
        mismatch.join("; ")
    );
    let mismatch = Value::List(mismatch.into_iter().map(string).collect());
    Ok(refuse_for(
        record,
        message,
        exits,
        vec![("mismatch", mismatch)],
    ))
}

/// Completes the interrupted bind of a `BRANCH_PLANNED` record, from its branch or from the trunk:
/// the first case that fits. Gives the `BRANCH_BOUND` record, with `HEAD` on the branch.
pub(super) fn reconcile_planned(
    ctx: &Context,
    key: &str,
    record: &Value,
    head: &HeadState,
) -> Res<Value> {
    let work_item_id = text(record, "work_item_id")?;
    let (branch, trunk) = (text(record, "branch")?, text(record, "trunk")?);
    let remote = text(item(record, "repository")?, "remote")?;
    let t = text(record, "branch_point")?;
    let mismatch = repository_mismatch(ctx, record)?;
    if !mismatch.is_empty() {
        return Err(planned_elsewhere(ctx, record, head, mismatch)?);
    }
    let local = local_branch(ctx, branch)?;
    let [remote_tip] = remote_refs(ctx, remote, [branch])?;
    let on_trunk = head.branch.as_deref() == Some(trunk);
    let absent = local.is_none() && remote_tip.is_none();
    let bound = |completed: &str| {
        let next = with(record, [("state", string(BRANCH_BOUND))]);
        let details = vec![("completed", string(completed))];
        write(ctx, key, &next, "bound", details)
    };

    // The stop came before the branch was made: bind again.
    if absent && on_trunk && ancestor(ctx, t, tip(head)?)? {
        let tip = tip(head)?;
        let policy = repo_policy::read_committed_policy(&ctx.repo_root, "HEAD")?;
        let items = worktree_items(&worktree_state(ctx)?)?;
        if let Some(policy) = policy.filter(|policy| policy.milestone_branches.enabled) {
            if bind_problems(ctx, work_item_id, items.get(work_item_id), tip)?.is_empty() {
                if tip == t {
                    return switch_and_bind(ctx, key, record);
                }
                let fields = [
                    ("branch_point", string(tip)),
                    ("policy", policy_snapshot(&policy)),
                ];
                let details = vec![("previous_branch_point", string(t))];
                let moved = write(ctx, key, &with(record, fields), "rebind", details)?;
                return switch_and_bind(ctx, key, &moved);
            }
        }
    }
    if let Some(local) = &local {
        if head.branch.as_deref() == Some(branch) && ancestor(ctx, t, local)? {
            return bound("from_branch");
        }
        // The branch is at the trunk's own commit: the switch changes no file.
        if local == t && on_trunk && head.commit.as_deref() == Some(t) {
            gitrepo::switch_at_head(&ctx.repo_root, branch, ctx.git())?;
            verify_on(ctx, branch, t)?;
            return bound("switched");
        }
    }
    for (place, commit) in [("local", &local), ("remote", &remote_tip)] {
        let Some(commit) = commit else {
            continue;
        };
        if !ancestor(ctx, t, commit)? {
            let message = format!(
                "the {place} {branch} ({commit}) does not descend from the recorded branch point \
                 {t} of the planned {work_item_id} binding, so the bind did not create it"
            );
            let exits = vec![format!(
                "remove or rename {branch}, after which the bind re-runs"
            )];
            let extra = vec![("observed", string(commit))];
            return Err(refuse_for(record, message, exits, extra));
        }
    }
    let (observation, exit) = if absent {
        let start = match &head.commit {
            Some(tip) if on_trunk && ancestor(ctx, t, tip)? => tip,
            _ => t,
        };
        let items = worktree_items(&worktree_state(ctx)?)?;
        let problems = if on_trunk {
            bind_problems(ctx, work_item_id, items.get(work_item_id), tip(head)?)?
        } else {
            vec![format!("HEAD is on {}", or_none(head.branch.as_deref()))]
        };
        let exit = if abandon_problems(ctx, record, head)?.is_empty() {
            format!(
                "if the plan was discarded, {}",
                cli(work_item_id, ABANDON, &ctx.repo_root)
            )
        } else {
            format!(
                "create {branch} and switch to it (`git switch -c {branch} {start}`), after which \
                 the binding completes"
            )
        };
        let observation = format!(
            "{branch} exists neither locally nor on {remote}, and the bind cannot re-run: {}",
            problems.join("; ")
        );
        (observation, exit)
    } else {
        let place = match local {
            Some(_) => "locally".to_owned(),
            None => format!("on {remote}"),
        };
        (
            format!("{branch} exists ({place}) at a descendant of {t}"),
            format!("switch to it (`git switch {branch}`), after which the binding completes"),
        )
    };
    let message = format!("the planned {work_item_id} binding cannot be completed: {observation}.");
    Err(refuse_for(record, message, vec![exit], Vec::new()))
}

/// Makes the branch of a `BRANCH_PLANNED` record at `HEAD`, which is its branch point.
fn switch_and_bind(ctx: &Context, key: &str, record: &Value) -> Res<Value> {
    let branch = text(record, "branch")?;
    gitrepo::create_and_switch(&ctx.repo_root, branch, ctx.git())?;
    verify_on(ctx, branch, text(record, "branch_point")?)?;
    let bound = with(record, [("state", string(BRANCH_BOUND))]);
    write(ctx, key, &bound, "bound", Vec::new())
}

/// A new record in `state`, for the branch point `point`.
pub(super) fn new_record(
    ctx: &Context,
    key: &str,
    policy: &RepositoryPolicy,
    work_item_id: &str,
    entry: &Value,
    branch: &str,
    (state, point): (&str, &str),
) -> Res<Value> {
    let remote = &policy.trunk_remote;
    let common = canonical_common_dir(ctx)?;
    let repository = dict([
        ("common_dir", string(common)),
        (
            "worktree_root",
            string(path_text(&py_realpath(&ctx.repo_root)?)),
        ),
        ("remote", string(remote)),
        (
            "remote_url",
            optional(gitrepo::remote_url(&ctx.repo_root, remote, ctx.git())?.as_deref()),
        ),
        ("forge_repository", string(&policy.forge_repository)),
    ]);
    let retired = abandoned_records(&ctx.runtime_root, key, work_item_id)?.len();
    let base = entry.get("base_commit").cloned().unwrap_or(Value::None);
    Ok(dict([
        ("schema_version", Value::int(SCHEMA_VERSION)),
        ("work_item_id", string(work_item_id)),
        ("repository", repository),
        ("policy", policy_snapshot(policy)),
        ("trunk", string(&policy.trunk_branch)),
        ("branch", string(branch)),
        ("branch_point", string(point)),
        ("workflow_base_commit", base),
        ("binding_generation", Value::Int((1 + retired).to_string())),
        ("state", string(state)),
        ("pr", Value::None),
        ("superseded_prs", Value::List(Vec::new())),
        ("merged_head", Value::None),
        ("last_observation", Value::None),
    ]))
}

/// Binds a work item of the trunk to its new branch. `abandoned`: an `ABANDONED` record of it is
/// still live, and is renamed aside first.
pub(super) fn bind(
    ctx: &Context,
    key: &str,
    policy: &RepositoryPolicy,
    head: &HeadState,
    work_item_id: &str,
    entry: &Value,
    abandoned: bool,
) -> Res<Proceed> {
    let branch = &policy.milestone_branches.branch_name(work_item_id)?;
    let remote = &policy.trunk_remote;
    let t = tip(head)?;
    let refused = |message: String, exits, extra| {
        let (id, branch) = (string(work_item_id), string(branch));
        Err(refuse(message, id, branch, exits, extra))
    };
    let problems = bind_problems(ctx, work_item_id, Some(entry), t)?;
    if !problems.is_empty() {
        let message = format!(
            "cannot bind {work_item_id} to {branch}: {}.",
            problems.join("; ")
        );
        let problems = Value::List(problems.into_iter().map(string).collect());
        return refused(message, Vec::new(), vec![("problems", problems)]);
    }
    let local = local_branch(ctx, branch)?.is_some();
    let name = format!("refs/heads/{branch}");
    let names = std::slice::from_ref(&name);
    let listing = gitrepo::ls_remote(&ctx.repo_root, remote, names, ctx.git())?;
    let on_remote = listing.iter().any(|(found, _)| *found == name);
    if local || on_remote {
        let mut exits = Vec::new();
        let mut places = Vec::new();
        if local {
            places.push("locally".to_owned());
            exits.push(if abandoned {
                format!("`git branch -d {branch}` (`-D` only to discard commits on it)")
            } else {
                format!(
                    "switch to {branch} if it is this milestone's branch, or remove or rename it"
                )
            });
        }
        if on_remote {
            places.push(format!("on {remote}"));
            exits.push(if abandoned {
                format!("`git push {remote} --delete {branch}`")
            } else {
                format!("remove {remote}/{branch}, which another clone may own")
            });
        }
        let what = if abandoned {
            "a leftover branch of the abandoned binding"
        } else {
            "a branch collision"
        };
        let message = format!(
            "cannot bind {work_item_id}: {branch} already exists ({}), {what}.",
            places.join(" and ")
        );
        return refused(message, exits, Vec::new());
    }
    if abandoned {
        retire_abandoned(&ctx.runtime_root, key, work_item_id)?;
    }
    let state = (BRANCH_PLANNED, t);
    let record = new_record(ctx, key, policy, work_item_id, entry, branch, state)?;
    let details = vec![("branch_point", string(t))];
    let record = write(ctx, key, &record, "bind_planned", details)?;
    Ok(Proceed {
        binding: Some(switch_and_bind(ctx, key, &record)?),
        action: "bound",
        ..Proceed::default()
    })
}
