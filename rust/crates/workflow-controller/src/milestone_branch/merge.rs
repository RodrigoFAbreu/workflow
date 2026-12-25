//! The merge of a ready pull request, and what a merged one left on the trunk.
//!
//! The Controller merges only when the policy opted in and only the accepted commit. The intent
//! `sending` is recorded before GitHub is asked, so after a stop the trunk, not a read of the pull
//! request that can lag, decides whether the merge happened. A merge that GitHub accepted, or whose
//! outcome cannot be known within the attempts, is never sent again.

use super::*;
use crate::forge::PullRequest;
use crate::repo_policy::MERGE_METHOD_SQUASH;

/// The merges that the Controller sends for one `READY` record.
pub const MERGE_ATTEMPTS: u32 = 3;
/// The merge states that GitHub merges at once.
pub const MERGEABLE_STATES: &[&str] = &["CLEAN", "HAS_HOOKS"];
/// The first Git with `git merge-tree --write-tree`.
pub const MERGE_TREE_MIN_GIT: (u64, u64, u64) = (2, 38, 0);

const AGAIN_WHEN_MERGEABLE: &str = "re-run the step once GitHub reports the pull request mergeable";
const AGAIN_WHEN_MERGED: &str = "re-run the step once GitHub shows the merge";
const AGAIN_WHEN_PUSHED: &str = "re-run the step once GitHub shows the pushed head";

fn by_hand(number: &PyInt) -> String {
    format!(
        "merge pull request #{} on GitHub with \"{SQUASH_BUTTON}\"",
        digits(number)
    )
}

fn squash_gate(
    code: &'static str,
    record: &Value,
    message: String,
    exits: Vec<String>,
    waitable: bool,
) -> Res<Gate> {
    Ok(Gate {
        merge_method: MERGE_METHOD_SQUASH,
        waitable,
        ..gate(code, record, message, exits)?
    })
}

/// The gate for a person's merge. `switched_off`: the policy opted in to auto-merge and the setting
/// `merge.auto` is off, which the text then says.
pub fn merge_gate(record: &Value, tip: Option<&str>, switched_off: bool) -> Res<Gate> {
    let pr = item(record, "pr")?;
    let (number, url) = (shown(Some(item(pr, "number")?))?, item(pr, "url")?);
    let url = shown(Some(url))?;
    let accepted = match record.get("accepted_head") {
        Some(Value::Str(accepted)) => Some(accepted.as_str()),
        _ => None,
    };
    let later = match (tip, accepted) {
        (Some(tip), Some(accepted)) if tip != accepted => format!(
            ". Local commits after the acceptance commit {accepted} (the tip is {tip}) are not \
             pushed to a ready pull request"
        ),
        _ => String::new(),
    };
    if is_squash(record)? {
        let never = if switched_off {
            "Auto-merge is switched off by `merge.auto` in the settings file, so the Controller \
             does not merge it"
        } else {
            "The Controller never merges"
        };
        let message = format!(
            "pull request #{number} ({url}) is ready; a human merges it on GitHub with \
             \"{SQUASH_BUTTON}\". The squash commit's subject is the pull request's title and its \
             body the pull request's body. {never}{later}"
        );
        let exit = format!("merge pull request #{number} on GitHub with \"{SQUASH_BUTTON}\"");
        return squash_gate(GATE_MERGE_PULL_REQUEST, record, message, vec![exit], false);
    }
    let message = format!(
        "pull request #{number} ({url}) is ready; a human merges it on GitHub with \
         \"{MERGE_BUTTON}\". Squash and rebase merges take the reviewed commits off {}. The \
         Controller never merges{later}",
        text(record, "trunk")?
    );
    let exit = format!("merge pull request #{number} on GitHub with \"{MERGE_BUTTON}\"");
    gate(GATE_MERGE_PULL_REQUEST, record, message, vec![exit])
}

/// `int(merge.get(key) or 0)`.
fn count(merge: &Value, key: &str) -> Res<PyInt> {
    match merge.get(key) {
        None | Some(Value::None) => Ok(PyInt::from_u64(0)),
        Some(value) => int(value),
    }
}

fn spent(attempts: &PyInt) -> bool {
    compare(attempts, &PyInt::from_u64(MERGE_ATTEMPTS.into())).is_ge()
}

/// Whether the attempts are spent and not every one was refused: a stop left an outcome unrecorded,
/// so GitHub may have merged.
pub(super) fn unconfirmed(merge: &Value) -> Res<bool> {
    let attempts = count(merge, "attempts")?;
    Ok(spent(&attempts) && compare(&count(merge, "refusals")?, &attempts).is_lt())
}

/// The end of readiness, and every step of a `READY` record. Without auto-merge it is
/// [`merge_gate`]. Otherwise the first condition that holds decides, over `pr`, this step's read of
/// the open pull request, and the branch that was just observed: a gate, with nothing sent, or one
/// merge of the accepted commit. Gives the record when the pull request is merged.
pub fn merge_step(
    ctx: &Context,
    key: &str,
    record: &Value,
    head: &HeadState,
    pr: &PullRequest,
) -> Res<Step> {
    if !auto_merge_applies(record, ctx)? {
        let switched_off = release_wait_applies(record)?;
        return merge_gate(record, head.commit.as_deref(), switched_off).map(Step::Gate);
    }
    let (branch, trunk) = (text(record, "branch")?, text(record, "trunk")?);
    let remote = text(item(record, "repository")?, "remote")?;
    let a = text(record, "accepted_head")?;
    let (number, by_hand) = (digits(&pr.number), by_hand(&pr.number));
    let stop = |code, message, exits, waitable| {
        squash_gate(code, record, message, exits, waitable).map(Step::Gate)
    };
    let tip = tip(head)?;
    if tip != a {
        let after = gitrepo::first_parent_log(&ctx.repo_root, a, tip, ctx.git())?;
        let message = format!(
            "{branch} has commits after the acceptance commit {a}: {}. The pull request was marked \
             ready at {a}, and the Controller merges only {a}, so it sends no merge while the \
             branch carries later commits. A human decides: merge anyway on GitHub with \
             \"{SQUASH_BUTTON}\", after which the merged-PR handling converges; otherwise this \
             gate persists",
            after.join(", ")
        );
        let exit =
            format!("merge pull request #{number} on GitHub anyway with \"{SQUASH_BUTTON}\"");
        return stop(GATE_POST_ACCEPTANCE_COMMITS, message, vec![exit], false);
    }
    let empty = Value::Dict(Vec::new());
    let merge = match record.get("merge") {
        Some(merge @ Value::Dict(_)) => merge,
        _ => &empty,
    };
    let state = merge.get("state");
    if state == Some(&string("accepted")) {
        return merge_accepted_gate(ctx, record, &pr.number).map(Step::Gate);
    }
    if state == Some(&string("sending")) {
        if let Some(squash) = squash_on_trunk(ctx, record, &pr.number)? {
            return adopt_squash(ctx, key, record, &pr.number, merge, &squash).map(Step::Gate);
        }
    }
    if unconfirmed(merge)? {
        return merge_unconfirmed_gate(ctx, record, &pr.number, merge).map(Step::Gate);
    }
    let remote_branch = nested(record, "last_observation", "remote_branch");
    if remote_branch != Some(&string(a)) || pr.head_oid != a {
        let message = format!(
            "pull request #{number} does not show the acceptance commit {a} ({remote}/{branch} is \
             {}; the pull request is at {}); the Controller sends no merge until it does",
            shown(remote_branch)?,
            pr.head_oid
        );
        let exits = vec![AGAIN_WHEN_PUSHED.to_owned()];
        return stop(GATE_PR_HEAD_NOT_ACCEPTED, message, exits, true);
    }
    if pr.is_draft {
        let message = format!(
            "pull request #{number} was converted back to a draft after it was marked ready, which \
             holds the merge; the Controller does not merge it. Exits: mark it ready for review on \
             GitHub, after which the next step merges it; or {by_hand}"
        );
        let ready = format!("mark pull request #{number} ready for review on GitHub");
        return stop(GATE_MERGE_HELD, message, vec![ready, by_hand], false);
    }
    if let Some(mut gate) = checks_gate(ctx, record, &pr.number)? {
        gate.waitable = gate.code == GATE_CHECKS_PENDING;
        if !gate.waitable {
            gate.message.push_str(
                ". The Controller merges the pull request once a re-run turns the checks green \
                 (the next step)",
            );
        }
        return Ok(Step::Gate(gate));
    }
    let state = pr.merge_state.as_str();
    if state == "DIRTY" {
        let message = format!(
            "pull request #{number} cannot be merged: GitHub reports a conflict with {trunk} \
             (DIRTY). The Controller does not integrate and sent no merge"
        );
        let exit = format!("resolve the conflict and {by_hand}");
        return stop(GATE_MERGE_PENDING, message, vec![exit], false);
    }
    if state == "BEHIND" {
        let message = format!(
            "GitHub reports pull request #{number} BEHIND {remote}/{trunk}: branch protection \
             requires the branch to be up to date before a merge, and the Controller does not \
             integrate (Workflow 2.5.1 and 2.6.0 have no transition that moves a work item's \
             base), so it sent no merge. The manual procedure: bring the pull request up to date \
             on GitHub and merge it with \"{SQUASH_BUTTON}\""
        );
        let exit = format!(
            "bring pull request #{number} up to date and merge it on GitHub with \
             \"{SQUASH_BUTTON}\""
        );
        return stop(GATE_INTEGRATION_REQUIRED, message, vec![exit], false);
    }
    if !MERGEABLE_STATES.contains(&state) {
        let why = match state {
            "BLOCKED" => "GitHub reports it BLOCKED with every check green: a branch-protection \
                          requirement other than the checks is outstanding (a required approving \
                          review, conversation resolution, signed commits or a deployment)"
                .to_owned(),
            "UNSTABLE" => "GitHub reports it UNSTABLE: a status that is not required is not \
                           green, and the Controller merges only a pull request with nothing \
                           outstanding"
                .to_owned(),
            "UNKNOWN" | "DRAFT" | "" => format!(
                "GitHub has not computed its mergeability yet ({})",
                if state.is_empty() { "no state" } else { state }
            ),
            _ => format!("GitHub reports its merge state as {state}"),
        };
        let message = format!(
            "pull request #{number} is not mergeable yet: {why}. The Controller sent no merge; the \
             next step merges it once GitHub reports it mergeable"
        );
        let exits = vec![AGAIN_WHEN_MERGEABLE.to_owned(), by_hand];
        return stop(GATE_MERGE_PENDING, message, exits, true);
    }
    let attempts = count(merge, "attempts")?;
    if spent(&attempts) {
        return Err(merge_refusal(record, &pr.number, merge)?);
    }
    send_merge(ctx, key, record, pr, merge, &attempts)
}

/// How a person recovers a binding whose merge never shows.
fn recover(ctx: &Context, record: &Value) -> Res<String> {
    let command = cli(text(record, "work_item_id")?, NEW_PR, &ctx.repo_root);
    Ok(format!(
        "close it on GitHub and recover the binding with {command}"
    ))
}

/// GitHub took the merge, and its reads do not show it yet.
pub fn merge_accepted_gate(ctx: &Context, record: &Value, number: &PyInt) -> Res<Gate> {
    let (by_hand, recover) = (by_hand(number), recover(ctx, record)?);
    let message = format!(
        "GitHub accepted the merge of pull request #{} at {}; it is not visible yet. The \
         Controller does not send it again. If it never appears: {by_hand}, or {recover}",
        digits(number),
        text(record, "accepted_head")?
    );
    let exits = vec![AGAIN_WHEN_MERGED.to_owned(), by_hand, recover];
    squash_gate(GATE_MERGE_PENDING, record, message, exits, true)
}

/// The attempts are spent and the outcome of one is unknown.
pub fn merge_unconfirmed_gate(
    ctx: &Context,
    record: &Value,
    number: &PyInt,
    merge: &Value,
) -> Res<Gate> {
    let (by_hand, recover) = (by_hand(number), recover(ctx, record)?);
    let attempts = count(merge, "attempts")?;
    // Fewer refusals than attempts, or this gate is not reached.
    let unknown = attempts
        .diff_u128(&count(merge, "refusals")?)
        .unwrap_or_default();
    let refused = match merge.get("refusal") {
        Some(Value::Str(refusal)) if !refusal.is_empty() => {
            format!(" (last refusal: {refusal})")
        }
        _ => String::new(),
    };
    let message = format!(
        "GitHub may already have merged pull request #{} at {}: the outcome of {unknown} of the \
         Controller's {} merges is unknown (the step stopped before it recorded it), and GitHub \
         refused the others{refused}. {}/{} does not show the squash commit yet. The Controller \
         sends no more. If the merge never appears: {by_hand}, or {recover}",
        digits(number),
        text(record, "accepted_head")?,
        digits(&attempts),
        text(item(record, "repository")?, "remote")?,
        text(record, "trunk")?,
    );
    let exits = vec![AGAIN_WHEN_MERGED.to_owned(), by_hand, recover];
    squash_gate(GATE_MERGE_PENDING, record, message, exits, true)
}

/// Every attempt was refused: the Controller sends nothing more for this record.
fn merge_refusal(record: &Value, pr: &PyInt, merge: &Value) -> Res<BranchError> {
    let message = format!(
        "GitHub refused the Controller's merge of pull request #{} {} times (last: {}); it sends \
         no more; after a person merges it, the next step closes out as for any merge",
        digits(pr),
        shown(merge.get("attempts"))?,
        shown(merge.get("refusal"))?
    );
    let extra = vec![("pr", number(pr)), ("merge", merge.clone())];
    Ok(refuse_for(record, message, vec![by_hand(pr)], extra))
}

/// The squash commit of the pull request `number` on the fetched remote trunk: a commit on the
/// first-parent chain since the merge base with the accepted commit, whose subject ends with
/// GitHub's ` (#<number>)` and whose content is the accepted commit squashed onto its parent. So an
/// unrelated commit that only has the suffix is never adopted.
pub fn squash_on_trunk(ctx: &Context, record: &Value, number: &PyInt) -> Res<Option<String>> {
    let remote = text(item(record, "repository")?, "remote")?;
    let trunk_tip = remote_trunk(ctx, remote, text(record, "trunk")?)?;
    let a = text(record, "accepted_head")?;
    let Some(base) = gitrepo::merge_base(&ctx.repo_root, a, &trunk_tip, ctx.git())? else {
        return Ok(None);
    };
    let suffix = format!(" (#{})", digits(number));
    let base = Some(base.as_str());
    let commits = gitrepo::first_parent_subjects(&ctx.repo_root, base, &trunk_tip, ctx.git())?;
    for (commit, subject) in commits {
        if subject.ends_with(&suffix) && squash_content(ctx, record, number, &commit, a)? {
            return Ok(Some(commit));
        }
    }
    Ok(None)
}

/// Records a merge that the trunk shows as accepted.
fn adopt_squash(
    ctx: &Context,
    key: &str,
    record: &Value,
    pr: &PyInt,
    merge: &Value,
    squash: &str,
) -> Res<Gate> {
    let fields = [
        ("state", string("accepted")),
        ("squash_commit", string(squash)),
    ];
    let details = vec![
        ("pr", number(pr)),
        ("head", item(record, "accepted_head")?.clone()),
        ("squash_commit", string(squash)),
    ];
    let accepted = with(record, [("merge", with(merge, fields))]);
    let record = write(ctx, key, &accepted, "merge_accepted", details)?;
    merge_accepted_gate(ctx, &record, pr)
}

/// What GitHub said, or else the refusal's own text.
fn forge_message(error: &ControllerError) -> String {
    let stderr = error.evidence.iter().find(|(key, _)| key == "stderr");
    match stderr {
        Some((_, Value::Str(stderr))) if !py_strip(stderr).is_empty() => {
            py_strip(stderr).to_owned()
        }
        _ => error.message.clone(),
    }
}

/// The intent, one merge of the accepted commit, and the read after it. A stop anywhere leaves
/// `sending`, which the next [`merge_step`] decides.
fn send_merge(
    ctx: &Context,
    key: &str,
    record: &Value,
    pr: &PullRequest,
    merge: &Value,
    attempts: &PyInt,
) -> Res<Step> {
    let a = text(record, "accepted_head")?;
    let sent = attempts.plus_one();
    let merge = with(
        merge,
        [
            ("state", string("sending")),
            ("head", string(a)),
            ("attempts", number(&sent)),
            ("last_attempt_at", string((ctx.clock)())),
        ],
    );
    let details = || vec![("pr", number(&pr.number)), ("head", string(a))];
    let intent = with(record, [("merge", merge.clone())]);
    let record = if attempts.digits == "0" {
        write(ctx, key, &intent, "merge_sent", details())?
    } else {
        rewrite(ctx, key, &intent)?
    };
    let forge = ctx.forge_of(&record)?;
    let subject = format!("{} (#{})", pr.title, digits(&pr.number));
    match forge.merge_squash(&pr.number, a, &subject, &pr.body) {
        Err(GitRepoError::Refused(error)) if error.kind.is_a(ErrorKind::ForgeError) => {
            return merge_refused(ctx, key, &record, pr, merge, &sent, &error);
        }
        other => other?,
    }
    let accepted = with(&merge, [("state", string("accepted"))]);
    let accepted = with(&record, [("merge", accepted)]);
    let record = write(ctx, key, &accepted, "merge_accepted", details())?;
    let reread = verified_pr(ctx, &record, &pr.number)?;
    if reread.state != "OPEN" {
        return pr_left_open(ctx, key, &record, &reread).map(Step::Record);
    }
    merge_accepted_gate(ctx, &record, &pr.number).map(Step::Gate)
}

/// The merge did not come back as done. A lost reply looks like a refusal: the pull request, then
/// the trunk, tell them apart.
fn merge_refused(
    ctx: &Context,
    key: &str,
    record: &Value,
    pr: &PullRequest,
    merge: Value,
    attempts: &PyInt,
    error: &ControllerError,
) -> Res<Step> {
    let reread = verified_pr(ctx, record, &pr.number)?;
    if reread.state != "OPEN" {
        return pr_left_open(ctx, key, record, &reread).map(Step::Record);
    }
    if let Some(squash) = squash_on_trunk(ctx, record, &pr.number)? {
        return adopt_squash(ctx, key, record, &pr.number, &merge, &squash).map(Step::Gate);
    }
    let message = forge_message(error);
    let known = merge.get("refusal") == Some(&string(&message));
    let refusals = count(&merge, "refusals")?.plus_one();
    let fields = [
        ("refusal", string(&message)),
        ("refusals", number(&refusals)),
    ];
    let merge = with(&merge, fields);
    let refused = with(record, [("merge", merge.clone())]);
    let record = if known {
        rewrite(ctx, key, &refused)?
    } else {
        let details = vec![
            ("pr", number(&pr.number)),
            ("attempts", number(attempts)),
            ("message", string(&message)),
        ];
        write(ctx, key, &refused, "merge_refused", details)?
    };
    if unconfirmed(&merge)? {
        return merge_unconfirmed_gate(ctx, &record, &pr.number, &merge).map(Step::Gate);
    }
    if spent(attempts) {
        return Err(merge_refusal(&record, &pr.number, &merge)?);
    }
    let text = format!(
        "GitHub refused the Controller's merge of pull request #{} (attempt {} of \
         {MERGE_ATTEMPTS}): {message}. The next step decides again, and sends again only when \
         GitHub reports it mergeable at {} with green checks",
        digits(&pr.number),
        digits(attempts),
        text(&record, "accepted_head")?
    );
    let exits = vec![AGAIN_WHEN_MERGEABLE.to_owned(), by_hand(&pr.number)];
    squash_gate(GATE_MERGE_PENDING, &record, text, exits, true).map(Step::Gate)
}

/// The gate of a `MERGED_REWRITTEN` record. It is shown once; after that the record never blocks.
pub fn report_rewrite(ctx: &Context, key: &str, record: &Value) -> Res<Gate> {
    let record = rewrite(
        ctx,
        key,
        &with(record, [("rewrite_gate_shown", Value::Bool(true))]),
    )?;
    let trunk = text(&record, "trunk")?;
    let message = format!(
        "pull request #{} was merged, but its head {} is not on {}/{trunk} (merge commit {}): a \
         squash or rebase merge rewrote the reviewed history, and the Workflow provenance on \
         {trunk} is unreachable. The Controller cannot undo this and does not switch; switch to \
         the trunk by hand. Disable squash and rebase merging in the repository's settings",
        shown(nested(&record, "pr", "number"))?,
        shown(Some(item(&record, "merged_head")?))?,
        text(item(&record, "repository")?, "remote")?,
        shown(record.get("merge_commit"))?,
    );
    let exits = vec![format!("git switch {trunk}")];
    gate(GATE_MERGE_METHOD_REWROTE_HISTORY, &record, message, exits)
}

/// What to do with the merged pull request `pr`, whose last head is `h`; without one, with the tip
/// `h` of a branch that reached the trunk without a pull request. Reads the commits
/// `branch_point..h` and the fetched trunk, never the working tree, and writes
/// `MERGED_BEFORE_ACCEPTANCE`, `MERGED`, `MERGED_REWRITTEN` or, for a [`verified_squash`] under the
/// `squash` merge method, `MERGED_SQUASHED`.
pub fn merged_handling(
    ctx: &Context,
    key: &str,
    record: &Value,
    pr: Option<&PullRequest>,
    h: &str,
) -> Res<Value> {
    let work_item_id = text(record, "work_item_id")?;
    let remote = text(item(record, "repository")?, "remote")?;
    let trunk = text(record, "trunk")?;
    let absent = || {
        Ok::<_, BranchError>(gitrepo::ref_commit(&ctx.repo_root, h, ctx.git(), false)?.is_none())
    };
    if let Some(pr) = pr {
        if absent()? {
            // The head branch was deleted on GitHub after the merge.
            let n = digits(&pr.number);
            let refspec = format!("refs/pull/{n}/head:refs/remotes/{remote}/pull/{n}");
            gitrepo::fetch(&ctx.repo_root, remote, &[refspec], ctx.git())?;
            if absent()? {
                let message = format!("the merged head {h} of pull request #{n} cannot be fetched");
                let extra = vec![("merged_head", string(h))];
                return Err(refuse_for(record, message, Vec::new(), extra));
            }
        }
    }
    let state = |state: &str, fields: Evidence| {
        let record = with(record, [("state", string(state))]);
        with(&with(&record, fields), pr.map(|pr| ("pr", pr_ref(pr))))
    };
    let search = find_acceptance_commit(ctx, work_item_id, text(record, "branch_point")?, h)?;
    let Some(a) = search.commit else {
        let untrailered = || optional(search.untrailered.as_deref());
        let next = state(
            MERGED_BEFORE_ACCEPTANCE,
            vec![("untrailered_completion", untrailered())],
        );
        let details = vec![("head", string(h)), ("untrailered", untrailered())];
        return write(ctx, key, &next, "merged_before_acceptance", details);
    };
    let heads = || vec![("merged_head", string(h)), ("accepted_head", string(&a))];
    let trunk_tip = remote_trunk(ctx, remote, trunk)?;
    if ancestor(ctx, h, &trunk_tip)? {
        let pr = pr.map_or(Value::None, |pr| number(&pr.number));
        let details = vec![("head", string(h)), ("pr", pr)];
        return write(ctx, key, &state(MERGED, heads()), "merged", details);
    }
    let merge_commit = || optional(pr.and_then(|pr| pr.merge_commit.as_deref()));
    let mut fields = heads();
    fields.push(("merge_commit", merge_commit()));
    if let Some(pr) = pr {
        if is_squash(record)? && verified_squash(ctx, record, pr, h, &trunk_tip)? {
            let details = vec![
                ("head", string(h)),
                ("merge_commit", merge_commit()),
                ("pr", number(&pr.number)),
            ];
            let next = state(MERGED_SQUASHED, fields);
            return write(ctx, key, &next, "merged_squashed", details);
        }
    }
    fields.push(("rewrite_gate_shown", Value::Bool(false)));
    let details = vec![("head", string(h)), ("remote_trunk", string(trunk_tip))];
    let next = state(MERGED_REWRITTEN, fields);
    write(ctx, key, &next, "merged_rewritten", details)
}

/// Whether the merged pull request `pr`, whose head `h` is not on the fetched trunk, was
/// squash-merged with the reviewed content. `false` is "not verified", also for what cannot be told
/// apart from a rebase. A read that cannot be decided refuses.
pub fn verified_squash(
    ctx: &Context,
    record: &Value,
    pr: &PullRequest,
    h: &str,
    remote_trunk: &str,
) -> Res<bool> {
    let (root, git) = (ctx.repo_root.as_path(), ctx.git());
    let Some(m) = pr.merge_commit.as_deref().filter(|m| !m.is_empty()) else {
        return Ok(false);
    };
    // The merge commit is on the trunk, with one parent and GitHub's squash subject.
    if gitrepo::ref_commit(root, m, git, false)?.as_deref() != Some(m)
        || !ancestor(ctx, m, remote_trunk)?
        || gitrepo::commit_parents(root, m, git)?.len() != 1
        || gitrepo::commit_subject(root, m, git)?
            != format!("{} (#{})", pr.title, digits(&pr.number))
    {
        return Ok(false);
    }
    // A rebase keeps the author, the author date and the message of `h`.
    if gitrepo::commit_identity(root, m, git)? == gitrepo::commit_identity(root, h, git)? {
        return Ok(false);
    }
    squash_content(ctx, record, &pr.number, m, h)
}

/// Whether `m` has one parent `p` and the tree of `h` squashed onto `p`: `h`'s own tree when `p` is
/// an ancestor of `h`, else that of `git merge-tree --write-tree p h`. Never runs a configured merge
/// driver, and refuses with a Git that is too old to decide.
pub fn squash_content(ctx: &Context, record: &Value, pr: &PyInt, m: &str, h: &str) -> Res<bool> {
    let (root, git) = (ctx.repo_root.as_path(), ctx.git());
    let parents = gitrepo::commit_parents(root, m, git)?;
    let [p] = &parents[..] else {
        return Ok(false);
    };
    let tree = gitrepo::tree_of(root, m, git)?;
    if ancestor(ctx, p, h)? {
        return Ok(tree == gitrepo::tree_of(root, h, git)?);
    }
    if !gitrepo::merge_drivers(root, git)?.is_empty() {
        return Ok(false);
    }
    let version = gitrepo::git_version(root, git)?;
    if version < MERGE_TREE_MIN_GIT {
        let dotted = |(major, minor, patch): (u64, u64, u64)| format!("{major}.{minor}.{patch}");
        let floor = dotted(MERGE_TREE_MIN_GIT);
        let message = format!(
            "pull request #{}'s merge commit {m} is verified against `git merge-tree \
             --write-tree`, which needs Git {floor} or later; this Git is {}",
            digits(pr),
            dotted(version)
        );
        let extra = vec![("pr", number(pr)), ("merge_commit", string(m))];
        let exits = vec![format!("upgrade Git to {floor} or later")];
        return Err(refuse_for(record, message, exits, extra));
    }
    Ok(gitrepo::merge_tree(root, p, h, git)? == Some(tree))
}
