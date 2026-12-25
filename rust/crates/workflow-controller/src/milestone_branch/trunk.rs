//! A step with `HEAD` on the trunk: the records that block it, the choice of the work item to bind,
//! and the start of a milestone.
//!
//! From the trunk a record is only reconciled: nothing here switches to its branch or makes a pull
//! request.

use super::*;

/// The top-level work items in progress that no binding holds, sorted.
pub(super) fn unbound_items(items: &Value, records: &[(String, Value)]) -> Res<Vec<String>> {
    let Value::Dict(items) = items else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for (id, entry) in items {
        let is_child = !matches!(entry.get("parent_work_item_id"), None | Some(Value::None));
        if entry.get("phase") == Some(&string(MILESTONE_COMPLETE)) || is_child {
            continue;
        }
        let bound = match records.iter().find(|(known, _)| known == id) {
            Some((_, record)) => text(record, "state")? != ABANDONED,
            None => false,
        };
        if !bound {
            found.push(id.clone());
        }
    }
    found.sort();
    Ok(found)
}

pub(super) fn on_trunk(
    ctx: &Context,
    key: &str,
    records: &[(String, Value)],
    head: &HeadState,
    policy: Option<&RepositoryPolicy>,
    requested: Option<&str>,
) -> Res<Outcome> {
    for (_, record) in records {
        let state = text(record, "state")?;
        if state == BRANCH_PLANNED {
            continue;
        }
        if state == MERGED_REWRITTEN && !truthy(record.get("rewrite_gate_shown")) {
            return report_rewrite(ctx, key, record).map(Outcome::Gate);
        }
        if TERMINAL_STATES.contains(&state) {
            continue;
        }
        if let Some(gate) = reconcile_from_trunk(ctx, key, record, head)? {
            return Ok(Outcome::Gate(gate));
        }
        let id = text(record, "work_item_id")?;
        if let Some(closed) = read_record(&ctx.runtime_root, key, id)? {
            if text(&closed, "state")? == CLOSED && stops_after_close(&closed) {
                return Ok(Outcome::Proceed(Proceed {
                    binding: Some(closed),
                    action: "closed_out",
                    stop: true,
                    ..Proceed::default()
                }));
            }
        }
    }
    let records = live_records(&ctx.runtime_root, key)?;
    for (_, record) in &records {
        if !TERMINAL_STATES.contains(&text(record, "state")?) {
            let bound = reconcile_planned(ctx, key, record, head)?;
            let head = gitrepo::head_state(&ctx.repo_root, ctx.git(), false)?;
            return on_bound_branch(ctx, key, &bound, &head, requested);
        }
    }
    let Some(policy) = policy.filter(|policy| policy.milestone_branches.enabled) else {
        return Ok(Outcome::Proceed(Proceed::default()));
    };
    let items = worktree_items(&worktree_state(ctx)?)?;
    let candidates = unbound_items(&items, &records)?;
    match &candidates[..] {
        [] => trunk_start(ctx, policy, head),
        [id] => {
            let entry = item(&items, id)?;
            let abandoned = records.iter().any(|(known, _)| known == id);
            bind(ctx, key, policy, head, id, entry, abandoned).map(Outcome::Proceed)
        }
        _ => {
            let message = format!(
                "several unbound work items are in progress on {}: {}; the Controller binds one \
                 milestone at a time",
                or_none(head.branch.as_deref()),
                candidates.join(", ")
            );
            let names = Value::List(candidates.iter().map(string).collect());
            Err(refuse_plain(message, vec![("candidates", names)]))
        }
    }
}

/// One record that is neither planned nor terminal, seen from the trunk. `None`: it is `CLOSED` now.
fn reconcile_from_trunk(
    ctx: &Context,
    key: &str,
    record: &Value,
    head: &HeadState,
) -> Res<Option<Gate>> {
    match text(record, "state")? {
        PR_OPEN | READY | MERGED | MERGED_SQUASHED | PR_CLOSED_UNMERGED => {
            close_out_from_trunk(ctx, key, record, head)
        }
        BRANCH_BOUND => {
            let h = branch_tip_for_trunk_side(ctx, record)?;
            if !prless_applies(ctx, record, &h)? {
                return Err(trunk_block(ctx, record, head)?);
            }
            require_not_checked_out_elsewhere(ctx, record)?;
            let merged = merged_handling(ctx, key, record, None, &h)?;
            trunk_merged(ctx, key, &merged, head)
        }
        PR_PLANNED => discover_from_trunk(ctx, key, record, head),
        _ => Err(trunk_block(ctx, record, head)?),
    }
}

/// Whether a binding closes without a pull request: its tip `h` is on the remote trunk, and the
/// work item is complete there.
fn prless_applies(ctx: &Context, record: &Value, h: &str) -> Res<bool> {
    let remote = text(item(record, "repository")?, "remote")?;
    let trunk_tip = remote_trunk(ctx, remote, text(record, "trunk")?)?;
    Ok(ancestor(ctx, h, &trunk_tip)?
        && is_complete(&committed_state(ctx, h)?, text(record, "work_item_id")?))
}

/// Goes on from what the handling of a merge wrote.
fn trunk_merged(ctx: &Context, key: &str, record: &Value, head: &HeadState) -> Res<Option<Gate>> {
    match text(record, "state")? {
        MERGED_BEFORE_ACCEPTANCE => Err(trunk_block(ctx, record, head)?),
        MERGED_REWRITTEN => report_rewrite(ctx, key, record).map(Some),
        _ => close_on_trunk(ctx, key, record),
    }
}

/// The close-out from the trunk of a record that has a pull request.
fn close_out_from_trunk(
    ctx: &Context,
    key: &str,
    record: &Value,
    head: &HeadState,
) -> Res<Option<Gate>> {
    require_not_checked_out_elsewhere(ctx, record)?;
    let state = text(record, "state")?;
    if CLOSE_OUT_STATES.contains(&state) {
        return close_on_trunk(ctx, key, record);
    }
    let pr = verified_pr(ctx, record, &pr_number(record)?)?;
    if pr.state == "OPEN" {
        let branch = text(record, "branch")?;
        let message = format!(
            "{} is bound to {branch} (binding state {state}), and its pull request #{} is open, so \
             the trunk cannot start a milestone.",
            text(record, "work_item_id")?,
            digits(&pr.number)
        );
        let again = if state == PR_CLOSED_UNMERGED {
            ", where the reopened pull request is taken up again"
        } else {
            ""
        };
        let exits = vec![format!("switch to it (`git switch {branch}`){again}")];
        return Err(refuse_for(
            record,
            message,
            exits,
            vec![("state", string(state))],
        ));
    }
    if pr.state == "CLOSED" {
        if state == PR_CLOSED_UNMERGED {
            return Err(trunk_block(ctx, record, head)?);
        }
        let closed = [("state", string(PR_CLOSED_UNMERGED)), ("pr", pr_ref(&pr))];
        return closed_unmerged(ctx, key, &with(record, closed), &pr.number, head);
    }
    let merged = merged_handling(ctx, key, record, Some(&pr), &pr.head_oid)?;
    trunk_merged(ctx, key, &merged, head)
}

/// Writes a `PR_CLOSED_UNMERGED` record, which then blocks the trunk.
fn closed_unmerged(
    ctx: &Context,
    key: &str,
    record: &Value,
    pr: &PyInt,
    head: &HeadState,
) -> Res<Option<Gate>> {
    let details = vec![("pr", number(pr)), ("side", string("trunk"))];
    let record = write(ctx, key, record, "pr_closed_unmerged", details)?;
    Err(trunk_block(ctx, &record, head)?)
}

/// The last step of a close-out from the trunk: the release wait, no commit left on the local
/// branch, the merge on the remote trunk, then `CLOSED`. The local trunk stays where it is: the
/// trunk start looks at it next.
fn close_on_trunk(ctx: &Context, key: &str, record: &Value) -> Res<Option<Gate>> {
    let record = match release_wait(ctx, key, record)? {
        Step::Gate(gate) => return Ok(Some(gate)),
        Step::Record(record) => record,
    };
    let branch = text(&record, "branch")?;
    let h = text(&record, "merged_head")?;
    let remote = text(item(&record, "repository")?, "remote")?;
    let trunk = text(&record, "trunk")?;
    if let Some(local) = local_branch(ctx, branch)? {
        if !ancestor(ctx, &local, h)? {
            return unmerged_commits_gate(ctx, &record, &local, true).map(Some);
        }
    }
    let trunk_tip = remote_trunk(ctx, remote, trunk)?;
    let (what, commit) = if text(&record, "state")? == MERGED_SQUASHED {
        ("squash commit", text(&record, "merge_commit")?)
    } else {
        ("merged head", h)
    };
    if !ancestor(ctx, commit, &trunk_tip)? {
        let message = format!("the {what} {commit} of {branch} is not on {remote}/{trunk}");
        let exits = vec![format!("fetch {remote}/{trunk} once the merge is visible")];
        return Err(refuse_for(&record, message, exits, Vec::new()));
    }
    let closed = with(&record, [("state", string(CLOSED))]);
    write(ctx, key, &closed, "closed", vec![("side", string("trunk"))])?;
    Ok(None)
}

/// Looks for the pull request of a `PR_PLANNED` record. None is made from the trunk.
fn discover_from_trunk(
    ctx: &Context,
    key: &str,
    record: &Value,
    head: &HeadState,
) -> Res<Option<Gate>> {
    require_not_checked_out_elsewhere(ctx, record)?;
    let found = discover(ctx, key, record)?;
    if let Some(refusal) = discovery_refusal(record, &found)? {
        return Err(refusal);
    }
    let superseded = ("superseded_prs", superseded_with(record, &found.closed)?);
    let what = match (found.row, found.prs.first()) {
        (Row::Merged, Some(pr)) => {
            let record = with(record, [superseded]);
            let merged = merged_handling(ctx, key, &record, Some(pr), &pr.head_oid)?;
            return trunk_merged(ctx, key, &merged, head);
        }
        (Row::ClosedUnmerged, Some(pr)) => {
            let fields = [
                ("state", string(PR_CLOSED_UNMERGED)),
                ("pr", pr_ref(pr)),
                superseded,
            ];
            return closed_unmerged(ctx, key, &with(record, fields), &pr.number, head);
        }
        (_, Some(pr)) => format!("its pull request #{} is open", digits(&pr.number)),
        (_, None) => {
            let h = branch_tip_for_trunk_side(ctx, record)?;
            if prless_applies(ctx, record, &h)? {
                let merged = merged_handling(ctx, key, record, None, &h)?;
                return trunk_merged(ctx, key, &merged, head);
            }
            "no pull request exists yet".to_owned()
        }
    };
    let branch = text(record, "branch")?;
    let message = format!(
        "{} is bound to {branch} (binding state {PR_PLANNED}), and {what}, so the trunk cannot \
         start a milestone.",
        text(record, "work_item_id")?
    );
    let exits = vec![format!("switch to it (`git switch {branch}`)")];
    let extra = vec![("state", string(PR_PLANNED))];
    Err(refuse_for(record, message, exits, extra))
}

/// The refusal of a record that blocks the trunk.
fn trunk_block(ctx: &Context, record: &Value, head: &HeadState) -> Res<BranchError> {
    let work_item_id = text(record, "work_item_id")?;
    let branch = text(record, "branch")?;
    let state = text(record, "state")?;
    let blocked = format!(
        "{work_item_id} is bound to {branch} (binding state {state}), so the trunk cannot start a \
         milestone."
    );
    let evidence = || vec![("state", string(state))];
    if state == PR_CLOSED_UNMERGED {
        let exits = gate_pr_closed_unmerged(ctx, record)?.exits;
        let message = format!("{blocked} Its pull request was closed without merge.");
        return Ok(refuse_for(record, message, exits, evidence()));
    }
    if state == MERGED_BEFORE_ACCEPTANCE {
        let exits = gate_merged_before_acceptance(ctx, record, head)?.exits;
        let mut message = format!("{blocked} It was merged before acceptance.");
        let untrailered = record.get("untrailered_completion");
        if truthy(untrailered) {
            message.push_str(&format!(
                " {} records it {MILESTONE_COMPLETE} without the `{TRAILER_WORK_ITEM}` trailer.",
                shown(untrailered)?
            ));
        }
        return Ok(refuse_for(record, message, exits, evidence()));
    }
    let remote = text(item(record, "repository")?, "remote")?;
    let exists = local_branch(ctx, branch)?.is_some() || {
        let [tip] = remote_refs(ctx, remote, [branch])?;
        tip.is_some()
    };
    if !exists {
        let last = last_tip(record)?;
        let message = format!("{blocked} {branch} exists neither locally nor on {remote}.");
        let exits = vec![format!(
            "restore it at the last observed tip (`git branch {branch} {last}`)"
        )];
        let mut evidence = evidence();
        evidence.push(("last_tip", string(last)));
        return Ok(refuse_for(record, message, exits, evidence));
    }
    let exits = if state == BRANCH_BOUND && abandon_problems(ctx, record, head)?.is_empty() {
        vec![
            format!(
                "if the plan was discarded, {}",
                cli(work_item_id, ABANDON, &ctx.repo_root)
            ),
            format!(
                "if it was stashed, switch back to {branch} and restore it (`git stash pop`, or \
                 `git restore`)"
            ),
        ]
    } else {
        vec![format!("switch to it (`git switch {branch}`)")]
    };
    Ok(refuse_for(record, blocked, exits, evidence()))
}

/// A milestone starts from a clean trunk that equals the remote's.
fn trunk_start(ctx: &Context, policy: &RepositoryPolicy, head: &HeadState) -> Res<Outcome> {
    let (trunk, remote) = (&policy.trunk_branch, &policy.trunk_remote);
    let refused = |message: String, exit: String, extra| {
        Err(refuse(
            message,
            Value::None,
            string(trunk),
            vec![exit],
            extra,
        ))
    };
    let changes = gitrepo::tracked_changes(&ctx.repo_root, ctx.git(), false)?;
    if !changes.is_empty() {
        let changes = Value::List(changes.into_iter().map(string).collect());
        return refused(
            format!(
                "the tracked tree on {trunk} has changes; a milestone starts from a clean trunk"
            ),
            "commit, stash or discard them".to_owned(),
            vec![("tracked_changes", changes)],
        );
    }
    let remote_tip = remote_trunk(ctx, remote, trunk)?;
    if head.commit.as_ref() == Some(&remote_tip) {
        return Ok(Outcome::Proceed(Proceed {
            action: "trunk_start",
            base: Some(remote_tip),
            ..Proceed::default()
        }));
    }
    let tip = tip(head)?;
    if ancestor(ctx, tip, &remote_tip)? {
        let (_, behind) = gitrepo::ahead_behind(&ctx.repo_root, tip, &remote_tip, ctx.git())?;
        let command = format!("git merge --ff-only {remote}/{trunk}");
        return Ok(Outcome::Gate(Gate {
            code: GATE_FAST_FORWARD_TRUNK,
            work_item_id: None,
            branch: Some(trunk.clone()),
            message: format!(
                "{trunk} is {behind} commit(s) behind {remote}/{trunk}; fast-forward it \
                 (`{command}`) before a milestone starts"
            ),
            exits: vec![command],
            merge_method: MERGE_METHOD_MERGE,
            waitable: false,
        }));
    }
    let ahead = ancestor(ctx, &remote_tip, tip)?;
    let extra = vec![("remote_commit", string(remote_tip))];
    if ahead {
        return refused(
            format!(
                "{trunk} has commits that are not on {remote}/{trunk}; a milestone starts from the \
                 published trunk"
            ),
            format!("push them to {remote}/{trunk}, or move them off {trunk}"),
            extra,
        );
    }
    refused(
        format!("{trunk} and {remote}/{trunk} have diverged"),
        format!("reconcile {trunk} with {remote}/{trunk} by hand"),
        extra,
    )
}
