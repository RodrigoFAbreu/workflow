//! A milestone branch without a record, which is adopted; and `milestone-binding`, with which the
//! operator takes a binding out of a state that no step leaves.

use workflow_core::pyfmt::py_repr_str;

use super::*;

/// The work item that the branch at `HEAD` names. The policy at the branch point decides when it
/// can, because the branch may have edited its own.
pub(super) fn adopt_candidate(
    ctx: &Context,
    policy: &RepositoryPolicy,
    head: &HeadState,
) -> Res<Option<String>> {
    let Some(branch) = &head.branch else {
        return Ok(None);
    };
    let inverted =
        |policy: &RepositoryPolicy| invert_branch(&policy.milestone_branches.branch_format, branch);
    let candidate = inverted(policy);
    let [trunk_tip] = remote_refs(ctx, &policy.trunk_remote, [&policy.trunk_branch])?;
    let point = branch_point(ctx, trunk_tip.as_deref(), head)?;
    let Some(point) = point else {
        return Ok(candidate);
    };
    match repo_policy::read_committed_policy(&ctx.repo_root, &point) {
        Ok(Some(found)) if found.milestone_branches.enabled => Ok(inverted(&found)),
        Ok(_) => Ok(candidate),
        Err(error) if inadmissible(&error).is_some() => Ok(candidate),
        Err(error) => Err(error),
    }
}

/// `merge-base(<remote>/<trunk>, HEAD)`.
fn branch_point(ctx: &Context, trunk_tip: Option<&str>, head: &HeadState) -> Res<Option<String>> {
    match trunk_tip {
        None => Ok(None),
        Some(trunk_tip) => gitrepo::merge_base(&ctx.repo_root, trunk_tip, tip(head)?, ctx.git()),
    }
}

/// The text of an `InvalidRepositoryPolicyError`.
fn inadmissible(error: &BranchError) -> Option<&str> {
    match error {
        GitRepoError::Refused(error)
            if error.kind.is_a(ErrorKind::InvalidRepositoryPolicyError) =>
        {
            Some(&error.message)
        }
        _ => None,
    }
}

/// Adopts the milestone branch at `HEAD`, which has no record: a person made it, or the runtime root
/// was lost. The step then goes on from the branch.
pub(super) fn adopt(
    ctx: &Context,
    key: &str,
    policy: &RepositoryPolicy,
    head: &HeadState,
    work_item_id: &str,
    requested: Option<&str>,
) -> Res<Outcome> {
    let branch = or_none(head.branch.as_deref());
    let (remote, trunk) = (&policy.trunk_remote, &policy.trunk_branch);
    let end = tip(head)?;
    let [trunk_tip, remote_branch] = remote_refs(ctx, remote, [trunk, branch])?;
    let mut problems = Vec::new();
    let point = branch_point(ctx, trunk_tip.as_deref(), head)?;
    if point.is_none() {
        problems.push(format!("{branch} shares no history with {remote}/{trunk}"));
    }
    let items = worktree_items(&worktree_state(ctx)?)?;
    let entry = items.get(work_item_id);
    let mut adopted = None;
    match (entry, &point) {
        (None, _) => problems.push(format!(
            "the working tree's {STATE_REL_PATH} has no entry for {work_item_id}"
        )),
        (Some(entry), Some(p)) => {
            if !matches!(entry.get("parent_work_item_id"), None | Some(Value::None)) {
                problems.push(format!(
                    "{work_item_id} is a remediation child, which never gets its own binding"
                ));
            }
            if !base_is_below(ctx, entry, p)? {
                problems.push(format!(
                    "{work_item_id}'s base_commit {} is not an ancestor of the branch point {p}",
                    shown(entry.get("base_commit"))?
                ));
            }
            if entry.get("phase") == Some(&string(MILESTONE_COMPLETE))
                && find_acceptance_commit(ctx, work_item_id, p, end)?
                    .commit
                    .is_none()
            {
                problems.push(format!(
                    "{work_item_id} is {MILESTONE_COMPLETE} but its acceptance commit is not on \
                     {p}..{end}"
                ));
            }
            if !matches!(entry.get("plan_approval"), None | Some(Value::None))
                && approval_commits(ctx, work_item_id, p, end)?.is_empty()
            {
                problems.push(format!(
                    "{work_item_id}'s plan approval commit is not on {p}..{end}; if it is on the \
                     trunk, it was approved on the trunk and needs manual recovery"
                ));
            }
            if let Some(commit) = &remote_branch {
                if !ancestor(ctx, commit, end)? {
                    problems.push(format!(
                        "{remote}/{branch} ({commit}) is not an ancestor of HEAD"
                    ));
                }
            }
            match repo_policy::read_committed_policy(&ctx.repo_root, p) {
                Ok(Some(found)) if found.milestone_branches.enabled => {
                    if found.milestone_branches.branch_name(work_item_id)? != branch {
                        problems.push(format!(
                            "the policy at the branch point {p} names another branch for \
                             {work_item_id}"
                        ));
                    }
                    adopted = Some((entry, p, found));
                }
                Ok(_) => problems.push(format!(
                    "the branch point {p} has no enabled milestone-branch policy"
                )),
                Err(error) => match inadmissible(&error) {
                    Some(message) => problems.push(format!(
                        "the policy at the branch point {p} is inadmissible: {message}"
                    )),
                    None => return Err(error),
                },
            }
        }
        (Some(_), None) => {}
    }
    let Some((entry, p, found)) = adopted.filter(|_| problems.is_empty()) else {
        let message = format!(
            "cannot adopt {branch} for {work_item_id}: {}.",
            problems.join("; ")
        );
        let problems = Value::List(problems.into_iter().map(string).collect());
        return Err(refuse(
            message,
            string(work_item_id),
            string(branch),
            vec![format!("switch to {trunk}")],
            vec![("problems", problems)],
        ));
    };
    let state = (BRANCH_BOUND, p.as_str());
    let record = new_record(ctx, key, &found, work_item_id, entry, branch, state)?;
    let details = vec![("branch_point", string(p))];
    let record = write(ctx, key, &record, "adopted", details)?;
    Ok(match on_bound_branch(ctx, key, &record, head, requested)? {
        Outcome::Proceed(found) => Outcome::Proceed(Proceed {
            work_item_override: found.work_item_override,
            binding: found.binding,
            action: "adopted",
            ..Proceed::default()
        }),
        gate => gate,
    })
}

/// `milestone-binding --new-pr` or `--abandon`: the checks in order, then the event and the new
/// record. A check that fails refuses and writes nothing. No ref and no pull request is touched.
/// The caller holds the lifecycle lock.
pub fn acknowledge(ctx: &Context, work_item_id: &str, disposition: &str) -> Res<Value> {
    let unbound = |message: String| {
        let id = string(work_item_id);
        Err(refuse(message, id, Value::None, Vec::new(), Vec::new()))
    };
    if !DISPOSITIONS.contains(&disposition) {
        return unbound(format!("unknown disposition {}", py_repr_str(disposition)));
    }
    let key = &repo_key(&gitrepo::common_dir(&ctx.repo_root, ctx.git())?)?;
    let Some(record) = read_record(&ctx.runtime_root, key, work_item_id)? else {
        return unbound(format!(
            "this repository has no binding record for {work_item_id}"
        ));
    };
    let record = &record;
    let state = text(record, "state")?;
    let (branch, trunk) = (text(record, "branch")?, text(record, "trunk")?);
    let refused = |message: String, exits| Err(refuse_for(record, message, exits, Vec::new()));
    let abandon = disposition == ABANDON;
    let refusal_state = REFUSAL_STATES.contains(&state);
    if !refusal_state && !(abandon && [BRANCH_PLANNED, BRANCH_BOUND].contains(&state)) {
        let message =
            format!("--{disposition} does not apply to the {state} binding of {work_item_id}");
        let extra = vec![("state", string(state))];
        return Err(refuse_for(record, message, Vec::new(), extra));
    }
    let head = gitrepo::head_state(&ctx.repo_root, ctx.git(), false)?;
    let on = head.branch.as_deref();
    if on != Some(trunk) && on != Some(branch) {
        let on = on.unwrap_or("a detached commit");
        let message = format!("HEAD is on {on}; run this from {trunk} or {branch}");
        return refused(message, Vec::new());
    }
    require_not_checked_out_elsewhere(ctx, record)?;
    // The recorded pull request must still show what the record says.
    let pr = record.get("pr").filter(|pr| !matches!(pr, Value::None));
    if let (Some(pr), true) = (pr, refusal_state) {
        let live = ctx.forge_of(record)?.view_pr(&int(item(pr, "number")?)?)?;
        let n = digits(&live.number);
        if live.state == "OPEN" {
            return refused(
                format!("pull request #{n} is open again"),
                vec![format!(
                    "switch to {branch}, where the next step continues with it"
                )],
            );
        }
        let expected = if state == PR_CLOSED_UNMERGED {
            "CLOSED"
        } else {
            "MERGED"
        };
        if live.state != expected {
            let message = format!(
                "pull request #{n} is {}, not {expected} as the {state} binding recorded",
                live.state
            );
            return refused(message, Vec::new());
        }
    }
    if abandon {
        let problems = abandon_problems(ctx, record, &head)?;
        if !problems.is_empty() {
            let exit = match state {
                BRANCH_PLANNED => format!(
                    "create {branch} and switch to it (`git switch -c {branch}`), after which the \
                     binding completes"
                ),
                BRANCH_BOUND => format!(
                    "restore the plan (`git restore {STATE_REL_PATH}` and the plan files, or \
                     `git stash pop`)"
                ),
                _ => cli(work_item_id, NEW_PR, &ctx.repo_root),
            };
            let message = format!("--abandon's precondition fails: {}.", problems.join("; "));
            let problems = Value::List(problems.into_iter().map(string).collect());
            let extra = vec![("problems", problems)];
            return Err(refuse_for(record, message, vec![exit], extra));
        }
    } else if state == MERGED_BEFORE_ACCEPTANCE {
        if let Some(problem) = new_pr_problem(ctx, record)? {
            let exits = vec![cli(work_item_id, ABANDON, &ctx.repo_root)];
            return refused(format!("--new-pr refused: {problem}."), exits);
        }
    }

    let updated = if abandon {
        with(record, [("state", string(ABANDONED))])
    } else {
        let mut superseded = list(record, "superseded_prs").to_vec();
        if let Some(pr) = pr {
            superseded.push(number(&int(item(pr, "number")?)?));
        }
        let updated = with(
            record,
            [
                ("state", string(BRANCH_BOUND)),
                ("pr", Value::None),
                ("superseded_prs", Value::List(superseded)),
            ],
        );
        // The merge attempts belong to the superseded pull request.
        without(updated, "merge")
    };
    let n = pr.and_then(|pr| pr.get("number"));
    let details = vec![
        ("disposition", string(disposition)),
        ("previous_state", string(state)),
        ("pr", n.cloned().unwrap_or(Value::None)),
        (
            "reason",
            string(format!(
                "milestone-binding --{disposition} on a {state} binding"
            )),
        ),
    ];
    event(ctx, key, record, "acknowledged", details)?;
    rewrite(ctx, key, &updated)
}

fn without(record: Value, key: &str) -> Value {
    match record {
        Value::Dict(mut items) => {
            items.retain(|(known, _)| known != key);
            Value::Dict(items)
        }
        other => other,
    }
}
