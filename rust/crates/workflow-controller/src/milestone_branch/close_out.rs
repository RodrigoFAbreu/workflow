//! After the merge: the wait for the release of the squash commit, and the return to the trunk.
//!
//! The wait only reads. It never builds, tags or publishes: a release that did not come is a gate,
//! and the next step looks again.

use workflow_core::pyfmt::os::py_exists;
use workflow_core::pyfmt::splitlines;

use super::*;
use crate::forge::Run;
use crate::release_txn::{self, Classification, ClassifyOptions, ReleaseContext, ReleaseTag};
use crate::repo_policy::MERGE_METHOD_SQUASH;
use crate::value::loads;

// The states of a record's `release` field besides those of a classification.
/// The merge was no verified squash.
pub const RELEASE_SKIPPED: &str = "SKIPPED";
/// The policy at the squash commit releases nothing.
pub const RELEASE_NONE: &str = "NONE";
/// A later release covers the squash commit.
pub const RELEASE_SUPERSEDED: &str = "SUPERSEDED";
/// The way out that every release gate names.
pub const HAND_RELEASE: &str = "publish by hand with `tools/release.py` (`docs/guide/ci-and-releases.md`, \"Checking a release by hand\"); the next step classifies the commit again and settles";

/// Whether the close-out of `record` ends the step: its release wait ran and settled.
pub fn stops_after_close(record: &Value) -> bool {
    match record.get("release") {
        Some(release @ Value::Dict(_)) => release.get("state") != Some(&string(RELEASE_SKIPPED)),
        _ => false,
    }
}

/// A settled `release` field in words.
pub fn release_text(release: &Value) -> Res<String> {
    let field = |key| shown(release.get(key));
    let is_given = |key| release.get(key).is_some_and(Value::truthy);
    let state = field("state")?;
    Ok(if state == RELEASE_SUPERSEDED {
        format!(
            "{} {} (a later release covering the squash commit)",
            field("tag")?,
            field("url")?
        )
    } else if is_given("tag") && is_given("url") {
        format!("{} {}", field("tag")?, field("url")?)
    } else if state == RELEASE_NONE {
        "NONE (the policy at the squash commit does not enable releases)".to_owned()
    } else if state == RELEASE_SKIPPED {
        format!("SKIPPED ({})", field("reason")?)
    } else {
        format!("{state} {}: {}", field("version")?, field("detail")?)
    })
}

/// What the release wait decided.
enum ReleaseOutcome {
    /// The record's field, and the event that says so.
    Settled(Value, &'static str),
    /// Why not yet, and the runs that can be started again.
    Pending(String, Vec<Run>),
    Failed(String, Vec<Run>),
}

fn runs_text(runs: &[Run]) -> String {
    let shown = runs.iter().map(|run| {
        let conclusion = run.conclusion.as_deref().filter(|text| !text.is_empty());
        format!(
            "run {} attempt {} ({}{}) {}",
            digits(&run.id),
            digits(&run.attempt),
            run.status,
            conclusion.map_or(String::new(), |text| format!(", {text}")),
            run.url
        )
    });
    shown.collect::<Vec<_>>().join(", ")
}

/// [`runs_text`], or that there are none.
fn reported(runs: &[Run]) -> String {
    if runs.is_empty() {
        "not reported yet".to_owned()
    } else {
        runs_text(runs)
    }
}

fn finished(runs: &[Run]) -> bool {
    !runs.is_empty() && runs.iter().all(|run| run.status == "completed")
}

fn unsuccessful(runs: &[Run]) -> Vec<Run> {
    let failed = |run: &&Run| run.conclusion.as_deref() != Some("success");
    runs.iter().filter(failed).cloned().collect()
}

/// The outcome of a classification that ends the wait.
fn settled(found: &Classification) -> Option<ReleaseOutcome> {
    let (state, version) = (string(found.state), string(&found.version));
    match (found.state, &found.release) {
        (release_txn::ALREADY_RELEASED, Some(release)) => {
            let field = dict([
                ("state", state),
                ("version", version),
                ("tag", string(&found.tag)),
                ("url", string(&release.url)),
            ]);
            Some(ReleaseOutcome::Settled(field, "released"))
        }
        (release_txn::NO_CHANGE | release_txn::ABANDONED_VERSION, _) => {
            let detail = string(&found.detail);
            let field = dict([("state", state), ("version", version), ("detail", detail)]);
            Some(ReleaseOutcome::Settled(field, "release_settled"))
        }
        _ => None,
    }
}

/// The outcome when the release of the covering tag is published.
fn superseded(rctx: &ReleaseContext, covering: Option<&ReleaseTag>) -> Res<Option<ReleaseOutcome>> {
    let Some(tag) = covering else {
        return Ok(None);
    };
    let release = rctx.forge.view_release(&tag.name)?;
    Ok(release.filter(|release| !release.is_draft).map(|release| {
        let field = dict([
            ("state", string(RELEASE_SUPERSEDED)),
            ("version", string(&tag.version)),
            ("tag", string(&tag.name)),
            ("url", string(release.url)),
            ("commit", string(&tag.commit)),
        ]);
        ReleaseOutcome::Settled(field, "release_settled")
    }))
}

fn published_nothing(workflow: &str, c: &str, m: &str) -> String {
    format!(
        "the publishing workflow {workflow} completed successfully for {c} and published nothing \
         covering {m}, which it does only when its own classification differed (for example, the \
         policy at {m} is not the one the Controller read)"
    )
}

/// Why the completed `runs` of the commit `c` did not release `m`, and the runs that failed.
fn runs_failure(workflow: &str, c: &str, m: &str, runs: &[Run]) -> (String, Vec<Run>) {
    let failed = unsuccessful(runs);
    if failed.is_empty() {
        return (published_nothing(workflow, c, m), failed);
    }
    let detail = format!(
        "the {workflow} run(s) for {c} did not succeed: {}",
        runs_text(&failed)
    );
    (detail, failed)
}

/// Decides about the squash commit of `record`: its classification, the runs of the publishing
/// workflow, and, before any failure, a covering tag and the run of the trunk's tip.
fn decide_release(
    ctx: &Context,
    record: &Value,
    rctx: &ReleaseContext,
    workflow: &str,
) -> Res<ReleaseOutcome> {
    let m = text(record, "merge_commit")?;
    let trunk = text(record, "trunk")?;
    let remote = text(item(record, "repository")?, "remote")?;
    let options = ClassifyOptions {
        verify_assets: false,
        tag_retry: true,
        ..ClassifyOptions::default()
    };
    let classify = || release_txn::classify(rctx, m, options);
    let runs_of = |commit: &str| rctx.forge.commit_runs(commit, trunk, workflow);

    let mut found = classify()?;
    if let Some(outcome) = settled(&found) {
        return Ok(outcome);
    }
    // The commit whose completed runs did not publish, with them.
    let mut ended: Option<(String, Vec<Run>)> = None;
    let mut failure;
    if found.publishes() {
        let runs = runs_of(m)?;
        if !finished(&runs) {
            // A run of `m` may never be reported: a later one can have published already.
            let covering = release_txn::covering_tag(rctx, m)?;
            if let Some(outcome) = superseded(rctx, covering.as_ref())? {
                return Ok(outcome);
            }
            let detail = format!(
                "{} is not published yet ({}), and the {workflow} run(s) for {m} are {}",
                found.tag,
                found.state,
                reported(&runs)
            );
            return Ok(ReleaseOutcome::Pending(detail, Vec::new()));
        }
        // It may have published since.
        found = classify()?;
        if let Some(outcome) = settled(&found) {
            return Ok(outcome);
        }
        if found.publishes() {
            failure = runs_failure(workflow, m, m, &runs);
            ended = Some((m.to_owned(), runs));
        } else {
            failure = (format!("{}: {}", found.state, found.detail), Vec::new());
        }
    } else {
        let mut detail = format!("{}: {}", found.state, found.detail);
        if !found.problems.is_empty() {
            detail.push_str(&format!(" ({})", found.problems.join("; ")));
        }
        failure = (detail, Vec::new());
    }
    let covering = release_txn::covering_tag(rctx, m)?;
    if let Some(outcome) = superseded(rctx, covering.as_ref())? {
        return Ok(outcome);
    }
    if let Some(tag) = covering {
        let (name, t) = (tag.name, tag.commit);
        let runs = runs_of(&t)?;
        if !finished(&runs) {
            let detail = format!(
                "{name} at {t}, a later trunk commit, covers {m} and is not published yet; the \
                 {workflow} run(s) for {t} are {}",
                reported(&runs)
            );
            return Ok(ReleaseOutcome::Pending(detail, Vec::new()));
        }
        failure = runs_failure(workflow, &t, m, &runs);
        ended = Some((t, runs));
    }
    let (detail, mut reruns) = failure;
    let Some((c, c_runs)) = ended else {
        return Ok(ReleaseOutcome::Failed(detail, reruns));
    };
    // A later run on the trunk can still recover it.
    let d = remote_trunk(ctx, remote, trunk)?;
    if d == c || !ancestor(ctx, &c, &d)? {
        return Ok(ReleaseOutcome::Failed(detail, reruns));
    }
    let runs = runs_of(&d)?;
    let ended = format!(
        "the {workflow} run(s) for {c} ended without publishing ({})",
        runs_text(&c_runs)
    );
    if !finished(&runs) {
        let detail = format!(
            "{ended}; the run(s) for {d} on the trunk can still publish the release covering {m}: \
             {}",
            reported(&runs)
        );
        return Ok(ReleaseOutcome::Pending(detail, reruns));
    }
    if let Some(outcome) = settled(&classify()?) {
        return Ok(outcome);
    }
    let covering = release_txn::covering_tag(rctx, m)?;
    if let Some(outcome) = superseded(rctx, covering.as_ref())? {
        return Ok(outcome);
    }
    let failed = unsuccessful(&runs);
    let detail = if failed.is_empty() {
        format!(
            "{ended}; {} ({})",
            published_nothing(workflow, &d, m),
            runs_text(&runs)
        )
    } else {
        format!(
            "{ended}; the run(s) for {d} did not succeed: {}",
            runs_text(&failed)
        )
    };
    reruns.extend(failed);
    Ok(ReleaseOutcome::Failed(detail, reruns))
}

/// Whether the last `release_failed` event of this binding has `detail`, so that it is written once
/// and not at every look. A line of the log that cannot be read is passed over.
fn release_failed_shown(ctx: &Context, key: &str, record: &Value, detail: &str) -> Res<bool> {
    let rel = events_rel(key, text(record, "work_item_id")?);
    let path = py_join(&ctx.runtime_root, &rel);
    if !py_exists(&path) {
        return Ok(false);
    }
    let raw = read_bytes(&path).map_err(|error| error.exception(&path))?;
    let generation = item(record, "binding_generation")?;
    let mut last = None;
    for line in splitlines(&String::from_utf8_lossy(&raw), false) {
        let Ok(event) = loads(line) else {
            continue;
        };
        if event.get("event") == Some(&string("release_failed"))
            && event.get("binding_generation") == Some(generation)
        {
            last = event.get("detail").cloned();
        }
    }
    Ok(last == Some(string(detail)))
}

/// The wait before the last step of close-out, from the branch and from the trunk: the record with
/// its `release` field, unchanged when no wait applies or it is settled, or a gate.
pub fn release_wait(ctx: &Context, key: &str, record: &Value) -> Res<Step> {
    let settled_before = !matches!(record.get("release"), None | Some(Value::None));
    if settled_before || !release_wait_applies(record)? {
        return Ok(Step::Record(record.clone()));
    }
    let state = text(record, "state")?;
    if state != MERGED_SQUASHED {
        let skipped = dict([
            ("state", string(RELEASE_SKIPPED)),
            ("reason", string("not a verified squash merge")),
        ]);
        let next = with(record, [("release", skipped)]);
        let details = vec![("merged_state", string(state))];
        return write(ctx, key, &next, "release_wait_skipped", details).map(Step::Record);
    }
    let m = text(record, "merge_commit")?;
    let workflow = binding_policy(record)?.milestone_branches.release_workflow;
    let policy = repo_policy::read_committed_policy(&ctx.repo_root, m)?;
    let outcome = match policy.filter(|policy| policy.release.enabled) {
        None => {
            let field = dict([("state", string(RELEASE_NONE))]);
            ReleaseOutcome::Settled(field, "release_settled")
        }
        Some(policy) => {
            let mut rctx = ReleaseContext::new(&ctx.repo_root, policy, ctx.forge_of(record)?);
            rctx.git_runner = ctx
                .git()
                .map(|git| Box::new(move |argv: &[_]| git(argv)) as Box<Runner>);
            rctx.sleep = Box::new(|seconds| (ctx.sleep)(seconds));
            match decide_release(ctx, record, &rctx, &workflow) {
                Err(GitRepoError::Refused(error))
                    if error.kind.is_a(ErrorKind::ReleaseTransactionError) =>
                {
                    let detail = format!("classifying {m} refused: {}", error.message);
                    ReleaseOutcome::Failed(detail, Vec::new())
                }
                other => other?,
            }
        }
    };
    let merged = format!(
        "pull request #{} was squash-merged as {m}",
        shown(nested(record, "pr", "number"))?
    );
    let rerun = |run: Run| {
        format!(
            "re-run the failed jobs of {} on GitHub (the release transaction resumes safely)",
            run.url
        )
    };
    let stop = |code, message, mut exits: Vec<String>, waitable| {
        exits.push(HAND_RELEASE.to_owned());
        Ok(Step::Gate(Gate {
            merge_method: MERGE_METHOD_SQUASH,
            waitable,
            ..gate(code, record, message, exits)?
        }))
    };
    match outcome {
        ReleaseOutcome::Settled(release, name) => {
            let next = with(record, [("release", release.clone())]);
            let details = vec![("merge_commit", string(m)), ("release", release)];
            write(ctx, key, &next, name, details).map(Step::Record)
        }
        ReleaseOutcome::Pending(detail, reruns) => {
            let message = format!(
                "{merged}; its release is not settled yet: {detail}. The Controller builds, tags \
                 and publishes nothing, and closes out once the release is published. If no run of \
                 `{workflow}` appears, {HAND_RELEASE}"
            );
            let mut exits =
                vec!["re-run the step once the publishing workflow has finished".to_owned()];
            exits.extend(reruns.into_iter().map(rerun));
            stop(GATE_RELEASE_PENDING, message, exits, true)
        }
        ReleaseOutcome::Failed(detail, reruns) => {
            if !release_failed_shown(ctx, key, record, &detail)? {
                let details = vec![("merge_commit", string(m)), ("detail", string(&detail))];
                event(ctx, key, record, "release_failed", details)?;
            }
            let message = format!(
                "{merged}, but its release did not publish: {detail}. The Controller builds, tags \
                 and publishes nothing, and does not close out; the next step classifies the \
                 commit again, so a re-run, a hand publication or a later trunk run that publishes \
                 the release settles this gate"
            );
            let exits = reruns.into_iter().map(rerun).collect();
            stop(GATE_RELEASE_FAILED, message, exits, false)
        }
    }
}

// ---------------------------------------------------------------------------
// Close-out from the branch.
// ---------------------------------------------------------------------------

/// The gate for commits on the bound branch that no merge took.
pub fn unmerged_commits_gate(
    ctx: &Context,
    record: &Value,
    tip: &str,
    from_trunk: bool,
) -> Res<Gate> {
    let (h, branch) = (text(record, "merged_head")?, text(record, "branch")?);
    let commits = gitrepo::first_parent_log(&ctx.repo_root, h, tip, ctx.git())?;
    let mut exits = vec![format!(
        "move them off {branch} (for example `git branch <new-branch> {branch}`, then `git reset \
         --keep {h}` on {branch})"
    )];
    if from_trunk {
        exits.push(format!(
            "delete the local {branch} (`git branch -D {branch}`)"
        ));
    }
    let message = format!(
        "{branch} has commits that were never merged: {}. They are never left behind silently. \
         Exits: {}",
        commits.join(", "),
        exits.join("; or ")
    );
    gate(GATE_UNMERGED_COMMITS, record, message, exits)
}

/// Close-out from the branch: the release wait, a clean tree whose tip is the merged head, then the
/// switch to the trunk, its fast-forward, `CLOSED`, and the trunk start. A release wait that ran ends
/// the step instead.
pub fn close_out_on_branch(
    ctx: &Context,
    key: &str,
    record: &Value,
    head: &HeadState,
) -> Res<Outcome> {
    let record = match release_wait(ctx, key, record)? {
        Step::Record(record) => record,
        Step::Gate(gate) => return Ok(Outcome::Gate(gate)),
    };
    let (branch, trunk) = (text(&record, "branch")?, text(&record, "trunk")?);
    let remote = text(item(&record, "repository")?, "remote")?;
    let h = text(&record, "merged_head")?;
    let refused = |message: String, exits| Err(refuse_for(&record, message, exits, Vec::new()));
    let changes = gitrepo::tracked_changes(&ctx.repo_root, ctx.git(), false)?;
    if !changes.is_empty() {
        let message = format!(
            "{branch} was merged, but the tracked tree has changes; close-out switches to {trunk} \
             only from a clean tree: {}",
            changes.join(", ")
        );
        let exits = vec!["commit, stash or discard them".to_owned()];
        return gate(GATE_DIRTY_TREE, &record, message, exits).map(Outcome::Gate);
    }
    let tip = tip(head)?;
    if tip != h {
        if ancestor(ctx, h, tip)? {
            return unmerged_commits_gate(ctx, &record, tip, false).map(Outcome::Gate);
        }
        return refused(
            format!("the tip of {branch} ({tip}) is not the merged head {h}"),
            vec![format!(
                "fast-forward {branch} to {h} (`git merge --ff-only {h}`)"
            )],
        );
    }
    let trunk_tip = remote_trunk(ctx, remote, trunk)?;
    let local_trunk = local_branch(ctx, trunk)?;
    if text(&record, "state")? == MERGED_SQUASHED {
        let m = text(&record, "merge_commit")?;
        if !ancestor(ctx, m, &trunk_tip)? {
            let message =
                format!("the squash commit {m} of the merged head {h} is not on {remote}/{trunk}");
            return refused(message, Vec::new());
        }
    } else if !ancestor(ctx, h, &trunk_tip)? {
        let message = format!("the merged head {h} is not on {remote}/{trunk}");
        return refused(message, Vec::new());
    }
    let behind = match &local_trunk {
        Some(local) => ancestor(ctx, local, &trunk_tip)?,
        None => false,
    };
    if !behind {
        return refused(
            format!(
                "the local {trunk} ({}) cannot fast-forward to {remote}/{trunk} ({trunk_tip})",
                or_none(local_trunk.as_deref())
            ),
            vec![format!("reconcile {trunk} with {remote}/{trunk} by hand")],
        );
    }
    gitrepo::switch(&ctx.repo_root, trunk, ctx.git())?;
    let onto = format!("refs/remotes/{remote}/{trunk}");
    gitrepo::fast_forward(&ctx.repo_root, trunk, &onto, ctx.git())?;
    verify_on(ctx, trunk, &trunk_tip)?;
    let closed = with(&record, [("state", string(CLOSED))]);
    let closed = write(
        ctx,
        key,
        &closed,
        "closed",
        vec![("side", string("branch"))],
    )?;
    if !stops_after_close(&closed) {
        return after_close(ctx, key);
    }
    Ok(Outcome::Proceed(Proceed {
        binding: Some(closed),
        action: "closed_out",
        stop: true,
        ..Proceed::default()
    }))
}
