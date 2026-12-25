//! The bound branch: the checks that no commit was lost, the push, and the gates of a binding that
//! cannot go on.

use super::*;

/// Every later preflight of a bound work item: the branch was not rewritten, and the remote branch
/// is absent or an ancestor of the tip. Then the remote branch, when it exists and is behind, is
/// fast-forwarded (unless `sync` is false), and what was seen is recorded.
pub fn observe_branch(
    ctx: &Context,
    key: &str,
    record: &Value,
    head: &HeadState,
    sync: bool,
) -> Res<Value> {
    let remote = text(item(record, "repository")?, "remote")?;
    let (trunk, branch) = (text(record, "trunk")?, text(record, "branch")?);
    let [remote_trunk, mut remote_branch] = remote_refs(ctx, remote, [trunk, branch])?;
    let Some(remote_trunk) = remote_trunk else {
        let message = format!("{remote} has no {trunk} branch");
        return Err(refuse_for(record, message, Vec::new(), Vec::new()));
    };
    let last = last_tip(record)?;
    let tip = tip(head)?;
    if !ancestor(ctx, last, tip)? {
        return Err(refuse_for(
            record,
            format!(
                "{branch} was rewritten: its tip {tip} does not descend from the last observed \
                 tip {last}"
            ),
            vec![format!("restore {branch} to a descendant of {last}")],
            vec![("last_tip", string(last)), ("tip", string(tip))],
        ));
    }
    if let Some(commit) = &remote_branch {
        if !ancestor(ctx, commit, tip)? {
            return Err(refuse_for(
                record,
                format!(
                    "{remote}/{branch} ({commit}) is not an ancestor of the local tip {tip}. The \
                     likely cause is GitHub's \"Update branch\" button, which pushes a merge commit \
                     to the milestone branch on the server"
                ),
                vec![format!(
                    "bring {branch} and {remote}/{branch} back into a fast-forward relation"
                )],
                vec![("remote_commit", string(commit)), ("tip", string(tip))],
            ));
        }
    }
    let mut record = record.clone();
    let mut observation: Evidence = Vec::new();
    if sync && remote_branch.as_deref().is_some_and(|commit| commit != tip) {
        record = push(ctx, key, &record, tip)?;
        remote_branch = Some(tip.to_owned());
        let push = dict([("intent", string(tip)), ("outcome", string(tip))]);
        observation.push(("push", push));
    }
    let fresh = ancestor(ctx, &remote_trunk, tip)?;
    let (_, behind) = gitrepo::ahead_behind(&ctx.repo_root, tip, &remote_trunk, ctx.git())?;
    // The streak of a gate's notifications outlives this rewrite.
    if let Some(gate) = nested(&record, "last_observation", "gate") {
        observation.push(("gate", gate.clone()));
    }
    observation.extend([
        ("tip", string(tip)),
        ("remote_branch", optional(remote_branch.as_deref())),
        ("remote_trunk", string(remote_trunk)),
        ("fresh", Value::Bool(fresh)),
        ("behind", Value::Int(behind.to_string())),
        ("observed_at", string((ctx.clock)())),
    ]);
    let observation = with(&Value::Dict(Vec::new()), observation);
    rewrite(
        ctx,
        key,
        &with(&record, [("last_observation", observation)]),
    )
}

/// Pushes the bound branch as a fast-forward: the intent is recorded first, and the remote is read
/// again after.
pub fn push(ctx: &Context, key: &str, record: &Value, tip: &str) -> Res<Value> {
    let remote = text(item(record, "repository")?, "remote")?;
    let branch = text(record, "branch")?;
    let push = |outcome| dict([("intent", string(tip)), ("outcome", outcome)]);
    let empty = Value::Dict(Vec::new());
    let last = record.get("last_observation").unwrap_or(&empty);
    let pending = with(last, [("push", push(Value::None))]);
    let intent = with(record, [("last_observation", pending.clone())]);
    let commit = || vec![("commit", string(tip))];
    let intent = write(ctx, key, &intent, "push_intent", commit())?;
    gitrepo::push_branch(&ctx.repo_root, remote, branch, ctx.git())?;
    let name = format!("refs/heads/{branch}");
    let names = std::slice::from_ref(&name);
    let listing = gitrepo::ls_remote(&ctx.repo_root, remote, names, ctx.git())?;
    let pushed = listing.into_iter().find(|(found, _)| *found == name);
    let pushed = pushed.map(|(_, commit)| commit);
    if pushed.as_deref() != Some(tip) {
        let message = format!(
            "pushing {branch} did not leave {remote}/{branch} at {tip} (it is at {})",
            or_none(pushed.as_deref())
        );
        return Err(refuse_for(record, message, Vec::new(), Vec::new()));
    }
    let fields = [("push", push(string(tip))), ("remote_branch", string(tip))];
    let done = with(&intent, [("last_observation", with(&pending, fields))]);
    write(ctx, key, &done, "pushed", commit())
}

/// The first step of making a pull request: the remote branch is at the local tip.
pub fn ensure_pushed(ctx: &Context, key: &str, record: &Value, tip: &str) -> Res<Value> {
    if nested(record, "last_observation", "remote_branch") == Some(&string(tip)) {
        return Ok(record.clone());
    }
    push(ctx, key, record, tip)
}

pub fn gate_pr_closed_unmerged(ctx: &Context, record: &Value) -> Res<Gate> {
    let work_item_id = text(record, "work_item_id")?;
    let number = shown(nested(record, "pr", "number"))?;
    let new_pr = cli(work_item_id, NEW_PR, &ctx.repo_root);
    let abandon = cli(work_item_id, ABANDON, &ctx.repo_root);
    let message = format!(
        "the pull request of {work_item_id} was closed without merge. The exits are exclusive: \
         reopen it on GitHub, or {new_pr}, or {abandon}; after --new-pr, do not also reopen the \
         old pull request. GitHub cannot reopen a pull request whose head branch was deleted on \
         GitHub: restore the branch there first, or use --new-pr or --abandon. If the branch has \
         already been merged into the trunk by hand, --new-pr is the exit to take"
    );
    let exits = vec![
        format!("reopen pull request #{number} on GitHub"),
        new_pr,
        abandon,
    ];
    gate(GATE_PR_CLOSED_UNMERGED, record, message, exits)
}

/// Why `--new-pr` would not help: the remote trunk has the work item complete, and the branch has
/// no acceptance commit.
pub fn new_pr_problem(ctx: &Context, record: &Value) -> Res<Option<String>> {
    let work_item_id = text(record, "work_item_id")?;
    let remote = text(item(record, "repository")?, "remote")?;
    let trunk = text(record, "trunk")?;
    let trunk_tip = remote_trunk(ctx, remote, trunk)?;
    if !is_complete(&committed_state(ctx, &trunk_tip)?, work_item_id) {
        return Ok(None);
    }
    let tip = branch_tip_for_trunk_side(ctx, record)?;
    let start = text(record, "branch_point")?;
    let found = find_acceptance_commit(ctx, work_item_id, start, &tip)?;
    Ok(found.commit.is_none().then(|| {
        format!(
            "{remote}/{trunk} already records {work_item_id} as {MILESTONE_COMPLETE} without an \
             acceptance commit on {start}..{tip}, so --new-pr would only record the same state again"
        )
    }))
}

pub fn gate_merged_before_acceptance(ctx: &Context, record: &Value, head: &HeadState) -> Res<Gate> {
    let work_item_id = text(record, "work_item_id")?;
    let branch = text(record, "branch")?;
    let can_abandon = abandon_problems(ctx, record, head)?.is_empty();
    let abandon = cli(work_item_id, ABANDON, &ctx.repo_root);
    let (exits, mut why) = match new_pr_problem(ctx, record)? {
        Some(alone) => {
            let why = format!("{alone}. Only --abandon remains: {abandon}");
            (vec![abandon], why)
        }
        None => {
            let mut exits = vec![cli(work_item_id, NEW_PR, &ctx.repo_root)];
            exits.extend(can_abandon.then_some(abandon));
            let why = format!("exits: {}", exits.join("; or "));
            (exits, why)
        }
    };
    if let Some(Value::Str(commit)) = record.get("untrailered_completion") {
        if !commit.is_empty() {
            why = format!(
                "{commit} records {work_item_id} as {MILESTONE_COMPLETE} without the \
                 `{TRAILER_WORK_ITEM}: {work_item_id}` trailer, so it is not an acceptance commit; \
                 {why}"
            );
        }
    }
    let message = format!(
        "{branch} was merged into {} before {work_item_id} was accepted; {why}",
        text(record, "trunk")?
    );
    gate(GATE_MERGED_BEFORE_ACCEPTANCE, record, message, exits)
}

pub fn gate_bound_item_missing(ctx: &Context, record: &Value, head: &HeadState) -> Res<Gate> {
    let work_item_id = text(record, "work_item_id")?;
    let restore = "restore the plan files (`git restore` them, or `git stash pop` if they were \
                   stashed), after which the step proceeds";
    let mut exits = vec![restore.to_owned()];
    if abandon_problems(ctx, record, head)?.is_empty() {
        exits.push(cli(work_item_id, ABANDON, &ctx.repo_root));
    }
    let message = format!(
        "{} is bound to {work_item_id}, but the working tree's {STATE_REL_PATH} has no entry for \
         it; no worker is launched. Exits: {}",
        text(record, "branch")?,
        exits.join("; or ")
    );
    gate(GATE_BOUND_ITEM_MISSING, record, message, exits)
}
