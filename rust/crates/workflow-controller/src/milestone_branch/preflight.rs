//! The preflight: which binding governs a step, and the states of a bound branch one after another
//! until one gives an outcome.

use super::*;

/// What a preflight tells the step.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Proceed(Proceed),
    Gate(Gate),
}

/// The policy at `HEAD`, for [`preflight`].
#[derive(Clone, Debug)]
pub enum HeadPolicy {
    /// The preflight reads it.
    Unread,
    /// The caller has read it.
    Read(Option<Box<RepositoryPolicy>>),
}

/// Finds the binding that governs this step, and does what it needs: a bind, an adoption, a push, a
/// pull request, a merge or a close-out. `requested` is an explicit `--work-item`.
pub fn preflight(ctx: &Context, requested: Option<&str>, policy: HeadPolicy) -> Res<Outcome> {
    let head = gitrepo::head_state(&ctx.repo_root, ctx.git(), false)?;
    let key = repo_key(&gitrepo::common_dir(&ctx.repo_root, ctx.git())?)?;
    let records = live_records(&ctx.runtime_root, &key)?;
    let policy = match policy {
        HeadPolicy::Read(policy) => policy.map(|policy| *policy),
        HeadPolicy::Unread => head_policy(ctx, &head)?,
    };
    let policy = policy.as_ref();
    if records.is_empty() && !repo_policy::milestone_branches_enabled(policy) {
        return Ok(Outcome::Proceed(Proceed::default()));
    }
    if let Some(branch) = &head.branch {
        for (_, record) in &records {
            if *item(record, "branch")? == string(branch) {
                return on_bound_branch(ctx, &key, record, &head, requested);
            }
        }
    }
    let Some(branch) = &head.branch else {
        return Err(refuse_plain(
            "HEAD is detached; attach it to the trunk or to a milestone branch",
            vec![("head", optional(head.commit.as_deref()))],
        ));
    };
    let trunks = trunks(policy, &records)?;
    if trunks.contains(branch) {
        return on_trunk(ctx, &key, &records, &head, policy, requested);
    }
    // A branch with the name of a milestone's, and no record.
    if let Some(policy) = policy {
        if let Some(id) = adopt_candidate(ctx, policy, &head)? {
            if !records.iter().any(|(known, _)| *known == id) {
                return adopt(ctx, &key, policy, &head, &id, requested);
            }
        }
    }
    let message = format!(
        "HEAD is on {branch}, which is neither the trunk ({}) nor a milestone branch this \
         repository can bind; switch to the trunk",
        trunks.join(", ")
    );
    Err(refuse(
        message,
        Value::None,
        string(branch),
        Vec::new(),
        Vec::new(),
    ))
}

fn head_policy(ctx: &Context, head: &HeadState) -> Res<Option<RepositoryPolicy>> {
    if head.commit.is_none() {
        return Ok(None);
    }
    repo_policy::read_committed_policy(&ctx.repo_root, "HEAD")
}

/// The trunk of the policy, or without one the trunks of the records, sorted.
pub(super) fn trunks(
    policy: Option<&RepositoryPolicy>,
    records: &[(String, Value)],
) -> Res<Vec<String>> {
    if let Some(policy) = policy {
        return Ok(vec![policy.trunk_branch.clone()]);
    }
    let mut trunks = Vec::new();
    for (_, record) in records {
        trunks.push(text(record, "trunk")?.to_owned());
    }
    trunks.sort();
    trunks.dedup();
    Ok(trunks)
}

/// `state.get(...)` of the working tree: an empty state has no items.
pub(super) fn worktree_items(state: &Value) -> Res<Value> {
    work_items(state, "the working tree's state")
}

/// The work item that a step on a bound branch is for, when it is neither the bound one nor one of
/// its remediation children.
pub(super) fn foreign_selection(
    state: &Value,
    items: &Value,
    work_item_id: &str,
    requested: Option<&str>,
) -> Res<Option<Value>> {
    let selected = match requested.filter(|id| !id.is_empty()) {
        Some(id) => string(id),
        None => match state.get("active_work_item_id") {
            None | Some(Value::None) => return Ok(None),
            Some(active) => active.clone(),
        },
    };
    let own = string(work_item_id);
    if selected == own {
        return Ok(None);
    }
    let entry = match &selected {
        Value::Str(id) => items.get(id),
        _ => None,
    };
    let parent = entry.and_then(|entry| entry.get("parent_work_item_id"));
    Ok((parent != Some(&own)).then_some(selected))
}

/// A step with `HEAD` on the branch of `record`.
pub fn on_bound_branch(
    ctx: &Context,
    key: &str,
    record: &Value,
    head: &HeadState,
    requested: Option<&str>,
) -> Res<Outcome> {
    let mut record = record.clone();
    let mut head = head.clone();
    let mut action = "observed";
    if text(&record, "state")? == BRANCH_PLANNED {
        record = reconcile_planned(ctx, key, &record, &head)?;
        head = gitrepo::head_state(&ctx.repo_root, ctx.git(), false)?;
        action = "completed";
    }
    // A pull request that is open again gives a state that goes on below.
    if text(&record, "state")? == PR_CLOSED_UNMERGED {
        record = reopen_reread(ctx, key, &record)?;
    }
    if is_stopped(&record)? {
        return stopped_on_branch(ctx, key, &record, &head).map(Outcome::Gate);
    }
    let work_item_id = text(&record, "work_item_id")?;
    let state = worktree_state(ctx)?;
    let items = worktree_items(&state)?;
    let Some(entry) = items.get(work_item_id) else {
        return gate_bound_item_missing(ctx, &record, &head).map(Outcome::Gate);
    };
    if let Some(selected) = foreign_selection(&state, &items, work_item_id, requested)? {
        let message = format!(
            "{} is neither {work_item_id}, which {} is bound to, nor one of its remediation children",
            shown(Some(&selected))?,
            text(&record, "branch")?
        );
        let extra = vec![("selected", selected)];
        return Err(refuse_for(&record, message, Vec::new(), extra));
    }
    let complete = entry.get("phase") == Some(&string(MILESTONE_COMPLETE));
    let instead = complete.then(|| work_item_id.to_owned());
    branch_cells(ctx, key, &record, &head, instead, action)
}

fn is_stopped(record: &Value) -> Res<bool> {
    let state = text(record, "state")?;
    Ok(TERMINAL_STATES.contains(&state) || REFUSAL_STATES.contains(&state))
}

/// The gate of a record in a terminal or refusal state.
fn stopped_on_branch(ctx: &Context, key: &str, record: &Value, head: &HeadState) -> Res<Gate> {
    let state = text(record, "state")?;
    if state == MERGED_REWRITTEN && !truthy(record.get("rewrite_gate_shown")) {
        return report_rewrite(ctx, key, record);
    }
    if TERMINAL_STATES.contains(&state) {
        let command = format!("git switch {}", text(record, "trunk")?);
        let message = format!(
            "the {} binding of {} is {state}; switch to the trunk (`{command}`)",
            text(record, "branch")?,
            text(record, "work_item_id")?
        );
        return gate(GATE_SWITCH_TO_TRUNK, record, message, vec![command]);
    }
    if state == PR_CLOSED_UNMERGED {
        return gate_pr_closed_unmerged(ctx, record);
    }
    gate_merged_before_acceptance(ctx, record, head)
}

/// The states of a bound branch, one after another, until one gives an outcome.
fn branch_cells(
    ctx: &Context,
    key: &str,
    record: &Value,
    head: &HeadState,
    work_item_override: Option<String>,
    mut action: &'static str,
) -> Res<Outcome> {
    let mut record = record.clone();
    let going_on = |record, action| {
        Ok(Outcome::Proceed(Proceed {
            work_item_override: work_item_override.clone(),
            binding: Some(record),
            action,
            ..Proceed::default()
        }))
    };
    let mut observed = false;
    loop {
        if is_stopped(&record)? {
            return stopped_on_branch(ctx, key, &record, head).map(Outcome::Gate);
        }
        let mut state = text(&record, "state")?.to_owned();
        let work_item_id = text(&record, "work_item_id")?.to_owned();
        if CLOSE_OUT_STATES.contains(&&*state) {
            return close_out_on_branch(ctx, key, &record, head);
        }
        if state == PR_OPEN || state == READY {
            let ready = state == READY;
            let pr = verified_pr(ctx, &record, &pr_number(&record)?)?;
            if pr.state != "OPEN" {
                record = pr_left_open(ctx, key, &record, &pr)?;
                continue;
            }
            if !observed {
                // Nothing is pushed past the accepted head of a ready pull request.
                record = observe_branch(ctx, key, &record, head, !ready)?;
                observed = true;
            }
            record = rewrite(ctx, key, &with(&record, [("pr", pr_ref(&pr))]))?;
            let step = if ready {
                merge_step(ctx, key, &record, head, &pr)?
            } else if !is_complete(&committed_state(ctx, "HEAD")?, &work_item_id) {
                if is_squash(&record)? {
                    sync_title(ctx, key, &record, &pr)?;
                }
                return going_on(record, action);
            } else {
                readiness(ctx, key, &record, head)?
            };
            match step {
                Step::Gate(gate) => return Ok(Outcome::Gate(gate)),
                // The Controller merged it, and the merge has been handled.
                Step::Record(merged) => record = merged,
            }
            continue;
        }
        if !observed {
            record = observe_branch(ctx, key, &record, head, true)?;
            observed = true;
        }
        if state == BRANCH_BOUND {
            let tip = tip(head)?;
            let trunk_tip = text(item(&record, "last_observation")?, "remote_trunk")?;
            if ancestor(ctx, tip, trunk_tip)? {
                // There is no commit to make a pull request of.
                if !is_complete(&committed_state(ctx, tip)?, &work_item_id) {
                    return going_on(record, action);
                }
                record = merged_handling(ctx, key, &record, None, tip)?;
                continue;
            }
            record = ensure_pushed(ctx, key, &record, tip)?;
            let planned = with(&record, [("state", string(PR_PLANNED))]);
            let details = vec![("tip", string(tip))];
            record = write(ctx, key, &planned, "pr_planned", details)?;
            state = PR_PLANNED.to_owned();
        }
        if state != PR_PLANNED {
            let message = format!("no branch-side cell for the {state} binding of {work_item_id}");
            let extra = vec![("state", string(state))];
            return Err(refuse_for(&record, message, Vec::new(), extra));
        }
        record = discover_on_branch(ctx, key, &record, head)?;
        match text(&record, "state")? {
            BRANCH_BOUND => return going_on(record, action),
            PR_OPEN if action == "observed" && truthy(nested(&record, "pr", "created")) => {
                action = "pr_created";
            }
            _ => {}
        }
    }
}

/// The end of a close-out from the branch: the trunk start, as for a repository without a work item
/// in progress.
pub(super) fn after_close(ctx: &Context, key: &str) -> Res<Outcome> {
    let head = gitrepo::head_state(&ctx.repo_root, ctx.git(), false)?;
    let policy = head_policy(ctx, &head)?;
    let records = live_records(&ctx.runtime_root, key)?;
    let outcome = on_trunk(ctx, key, &records, &head, policy.as_ref(), None)?;
    Ok(match outcome {
        Outcome::Proceed(Proceed {
            action: "none" | "trunk_start",
            base,
            ..
        }) => Outcome::Proceed(Proceed {
            action: "closed_out",
            base,
            ..Proceed::default()
        }),
        other => other,
    })
}
