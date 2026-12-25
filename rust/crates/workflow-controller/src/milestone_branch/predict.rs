//! `explain`: what the next preflight would do, told from local Git and the records only.
//!
//! Nothing is fetched and `gh` never runs, so whatever depends on them is said "as of" the last
//! observation. The step itself decides.

use super::*;

/// The parts of a prediction besides its action and its detail.
#[derive(Default)]
struct About<'a> {
    record: Option<&'a Value>,
    // Without a record.
    work_item_id: Option<&'a str>,
    branch: Option<&'a str>,
    gate: Option<&'static str>,
    /// Whether it depends on the remote or on GitHub.
    network: bool,
    base: Option<&'a str>,
}

fn prediction(action: &str, detail: impl Into<String>, about: About) -> Res<Value> {
    let record = about.record;
    let seen = record.and_then(|record| nested(record, "last_observation", "observed_at"));
    let mut detail = detail.into();
    if about.network {
        let seen = match seen {
            Some(at) if truthy(seen) => shown(Some(at))?,
            _ => "no observation yet".to_owned(),
        };
        detail = format!("{detail} (as of {seen})");
    }
    let of = |key, other: Option<&str>| match record {
        Some(record) => item(record, key).cloned(),
        None => Ok(optional(other)),
    };
    let seen = seen.filter(|_| about.network);
    Ok(dict([
        ("action", string(action)),
        ("work_item_id", of("work_item_id", about.work_item_id)?),
        ("branch", of("branch", about.branch)?),
        ("binding_state", of("state", None)?),
        ("gate", optional(about.gate)),
        ("detail", string(detail)),
        ("as_of", seen.cloned().unwrap_or(Value::None)),
        ("base", optional(about.base)),
    ]))
}

/// The outcome of the next preflight; `None` for a repository without milestone branches.
pub fn predict(ctx: &Context, requested: Option<&str>) -> Res<Option<Value>> {
    let found = probe(ctx)?;
    if found.inactive() {
        return Ok(None);
    }
    let head = gitrepo::head_state(&ctx.repo_root, ctx.git(), false)?;
    let policy = if found.policy_committed {
        repo_policy::read_committed_policy(&ctx.repo_root, "HEAD")?
    } else {
        None
    };
    let policy = policy.as_ref();
    let records = &found.records;
    if let Some(record) = governing(records, &head)? {
        return predict_on_branch(ctx, record, &head, requested).map(Some);
    }
    let none = About::default;
    if records.is_empty() && !repo_policy::milestone_branches_enabled(policy) {
        return prediction("proceed", NOT_ENABLED, none()).map(Some);
    }
    let Some(branch) = &head.branch else {
        let detail = "HEAD is detached; attach it to the trunk or to a milestone branch";
        return prediction("refuse", detail, none()).map(Some);
    };
    if trunks(policy, records)?.contains(branch) {
        return predict_on_trunk(ctx, records, &head, policy).map(Some);
    }
    let candidate =
        policy.and_then(|policy| invert_branch(&policy.milestone_branches.branch_format, branch));
    if let Some(id) = candidate {
        if !records.iter().any(|(known, _)| *known == id) {
            let detail = format!(
                "{branch} is adopted as the branch of {id}, subject to the adopt preconditions"
            );
            let about = About {
                work_item_id: Some(&id),
                branch: Some(branch),
                ..none()
            };
            return prediction("adopt", detail, about).map(Some);
        }
    }
    let detail = format!(
        "HEAD is on {branch}, which is neither the trunk nor a milestone branch this repository can \
         bind"
    );
    let about = About {
        branch: Some(branch),
        ..none()
    };
    prediction("refuse", detail, about).map(Some)
}

const NOT_ENABLED: &str = "the policy at HEAD does not enable milestone branches";
const REWRITTEN: &str = "the merge rewrote the reviewed history";

fn predict_on_branch(
    ctx: &Context,
    record: &Value,
    head: &HeadState,
    requested: Option<&str>,
) -> Res<Value> {
    let state = text(record, "state")?;
    let work_item_id = text(record, "work_item_id")?;
    let branch = text(record, "branch")?;
    let trunk = text(record, "trunk")?;
    let local = |action, detail: String| {
        let about = About {
            record: Some(record),
            ..About::default()
        };
        prediction(action, detail, about)
    };
    let remote = |action, detail: String| {
        let about = About {
            record: Some(record),
            network: true,
            ..About::default()
        };
        prediction(action, detail, about)
    };
    let gated = |action, detail: String, gate, network| {
        let about = About {
            record: Some(record),
            gate: Some(gate),
            network,
            ..About::default()
        };
        prediction(action, detail, about)
    };
    if state == BRANCH_PLANNED {
        let detail = format!("the interrupted bind of {work_item_id} completes");
        return local("complete_binding", detail);
    }
    if state == MERGED_REWRITTEN && !truthy(record.get("rewrite_gate_shown")) {
        let code = GATE_MERGE_METHOD_REWROTE_HISTORY;
        return gated("gate", REWRITTEN.to_owned(), code, false);
    }
    if TERMINAL_STATES.contains(&state) {
        let detail = format!("the binding is {state}; switch to {trunk}");
        return gated("gate", detail, GATE_SWITCH_TO_TRUNK, false);
    }
    if state == PR_CLOSED_UNMERGED {
        let detail = "the pull request was closed without merge, unless it has been reopened";
        return gated("gate", detail.to_owned(), GATE_PR_CLOSED_UNMERGED, true);
    }
    if state == MERGED_BEFORE_ACCEPTANCE {
        let detail = "the branch was merged before acceptance".to_owned();
        return gated("gate", detail, GATE_MERGED_BEFORE_ACCEPTANCE, false);
    }
    let tree = worktree_state(ctx)?;
    let items = worktree_items(&tree)?;
    if items.get(work_item_id).is_none() {
        let detail = format!("{work_item_id} is missing from the working tree's state");
        return gated("gate", detail, GATE_BOUND_ITEM_MISSING, false);
    }
    if let Some(selected) = foreign_selection(&tree, &items, work_item_id, requested)? {
        let detail = format!(
            "{} is neither {work_item_id}, which {branch} is bound to, nor one of its remediation \
             children",
            shown(Some(&selected))?
        );
        return local("refuse", detail);
    }
    if state == MERGED {
        let detail = format!("the merged binding closes out and HEAD switches to {trunk}");
        return local("close_out", detail);
    }
    if state == MERGED_SQUASHED {
        if let Some(waiting) = predict_release(record)? {
            return Ok(waiting);
        }
        let detail = format!(
            "the squash-merged binding closes out and HEAD switches to {trunk}{}",
            stop_text(record)?
        );
        return local("close_out", detail);
    }
    if state == READY {
        if !auto_merge_applies(record, ctx)? {
            let detail = "the pull request is ready; a human merges it".to_owned();
            return gated("gate", detail, GATE_MERGE_PULL_REQUEST, true);
        }
        let empty = Value::Dict(Vec::new());
        let merge = record.get("merge").unwrap_or(&empty);
        let accepted_head = || shown(Some(item(record, "accepted_head")?));
        if merge.get("state") == Some(&string("accepted")) {
            let detail = format!(
                "GitHub accepted the merge at {}; the step waits for it to be visible",
                accepted_head()?
            );
            return gated("wait_merge", detail, GATE_MERGE_PENDING, true);
        }
        if unconfirmed(merge)? {
            let detail = format!(
                "GitHub may already have merged at {}; the step waits for it to be visible and \
                 sends no more",
                accepted_head()?
            );
            return gated("wait_merge", detail, GATE_MERGE_PENDING, true);
        }
        let detail = format!(
            "the Controller merges the pull request at {} if GitHub reports it mergeable with \
             green checks",
            accepted_head()?
        );
        return remote("merge", detail);
    }
    let tip = head.commit.as_deref();
    let complete = tip.is_some() && is_complete(&committed_state(ctx, "HEAD")?, work_item_id);
    if state == PR_OPEN {
        if complete {
            let detail = "readiness is checked and the pull request is marked ready if it holds";
            return remote("ready", detail.to_owned());
        }
        let pushed = nested(record, "last_observation", "remote_branch");
        if *pushed.unwrap_or(&Value::None) != optional(tip) {
            return remote("push", format!("{branch} is pushed at {}", or_none(tip)));
        }
        return remote("proceed", "the pull request is open".to_owned());
    }
    if state == PR_PLANNED {
        let detail = "the pull request is discovered, or created as a draft".to_owned();
        return remote("create_pr", detail);
    }
    let name = text(item(record, "repository")?, "remote")?;
    let trunk_tip = local_remote_trunk(ctx, name, trunk)?;
    let trunk_tip = trunk_tip
        .as_deref()
        .or_else(|| nested_text(record, "last_observation", "remote_trunk"));
    if let (Some(tip), Some(trunk_tip)) = (tip, trunk_tip) {
        if !ancestor(ctx, tip, trunk_tip)? {
            let detail = format!("{branch} is pushed and a draft pull request is created");
            return remote("create_pr", detail);
        }
    }
    if complete {
        return remote("close_out", "the PR-less close-out runs".to_owned());
    }
    remote(
        "proceed",
        format!("{branch} has no commit beyond the trunk yet"),
    )
}

/// `refs/remotes/<remote>/<trunk>`, as the last fetch left it.
fn local_remote_trunk(ctx: &Context, remote: &str, trunk: &str) -> Res<Option<String>> {
    let name = format!("refs/remotes/{remote}/{trunk}");
    gitrepo::ref_commit(&ctx.repo_root, &name, ctx.git(), false)
}

/// The release wait of a `MERGED_SQUASHED` record, when it applies and has not settled.
fn predict_release(record: &Value) -> Res<Option<Value>> {
    let settled = !matches!(record.get("release"), None | Some(Value::None));
    if settled || !release_wait_applies(record)? {
        return Ok(None);
    }
    let detail = format!(
        "the step classifies the squash commit {} and waits for its release, then closes out and \
         stops",
        shown(record.get("merge_commit"))?
    );
    let about = About {
        record: Some(record),
        network: true,
        ..About::default()
    };
    prediction("wait_release", detail, about).map(Some)
}

fn stop_text(record: &Value) -> Res<String> {
    if !stops_after_close(record) {
        return Ok(String::new());
    }
    let release = release_text(item(record, "release")?)?;
    Ok(format!("; the step then stops (release: {release})"))
}

fn predict_on_trunk(
    ctx: &Context,
    records: &[(String, Value)],
    head: &HeadState,
    policy: Option<&RepositoryPolicy>,
) -> Res<Value> {
    for (_, record) in records {
        let state = text(record, "state")?;
        let id = text(record, "work_item_id")?;
        let about = || About {
            record: Some(record),
            ..About::default()
        };
        match state {
            BRANCH_PLANNED => {
                let detail = format!("the interrupted bind of {id} completes");
                return prediction("complete_binding", detail, about());
            }
            MERGED_REWRITTEN if !truthy(record.get("rewrite_gate_shown")) => {
                let about = About {
                    gate: Some(GATE_MERGE_METHOD_REWROTE_HISTORY),
                    ..about()
                };
                return prediction("gate", REWRITTEN, about);
            }
            MERGED => {
                let detail = "the merged binding closes out from the trunk";
                return prediction("close_out", detail, about());
            }
            MERGED_SQUASHED => {
                if let Some(waiting) = predict_release(record)? {
                    return Ok(waiting);
                }
                let detail = format!(
                    "the squash-merged binding closes out from the trunk{}",
                    stop_text(record)?
                );
                return prediction("close_out", detail, about());
            }
            _ if !TERMINAL_STATES.contains(&state) => {
                let detail = format!(
                    "{id} is bound to {} (binding state {state}), so the trunk cannot start a \
                     milestone, unless its pull request has been merged",
                    text(record, "branch")?
                );
                let about = About {
                    network: true,
                    ..about()
                };
                return prediction("refuse", detail, about);
            }
            _ => {}
        }
    }
    let Some(policy) = policy.filter(|policy| policy.milestone_branches.enabled) else {
        return prediction("proceed", NOT_ENABLED, About::default());
    };
    let items = worktree_items(&worktree_state(ctx)?)?;
    let candidates = unbound_items(&items, records)?;
    if let [id] = &candidates[..] {
        let branch = policy.milestone_branches.branch_name(id)?;
        let detail = format!("{id} is bound to {branch}, subject to the bind preconditions");
        let about = About {
            work_item_id: Some(id),
            branch: Some(&branch),
            ..About::default()
        };
        return prediction("bind", detail, about);
    }
    if !candidates.is_empty() {
        let detail = format!(
            "several unbound work items are in progress: {}",
            candidates.join(", ")
        );
        let about = About {
            branch: head.branch.as_deref(),
            ..About::default()
        };
        return prediction("refuse", detail, about);
    }
    let (trunk, remote) = (&policy.trunk_branch, &policy.trunk_remote);
    let on = || About {
        branch: Some(trunk),
        ..About::default()
    };
    if !gitrepo::tracked_changes(&ctx.repo_root, ctx.git(), false)?.is_empty() {
        let detail = format!("the tracked tree on {trunk} has changes");
        return prediction("refuse", detail, on());
    }
    let remote_tip = local_remote_trunk(ctx, remote, trunk)?;
    let fetched = format!("as of the last fetch of {remote}/{trunk}");
    let (Some(remote_tip), Some(tip)) = (&remote_tip, &head.commit) else {
        let detail = format!("the trunk start compares {trunk} with {remote}/{trunk} ({fetched})");
        return prediction("proceed", detail, on());
    };
    if remote_tip == tip {
        let detail = format!("{trunk} equals {remote}/{trunk} ({fetched})");
        let about = About {
            base: Some(tip),
            ..on()
        };
        return prediction("proceed", detail, about);
    }
    if ancestor(ctx, tip, remote_tip)? {
        let detail = format!("{trunk} is behind {remote}/{trunk} ({fetched})");
        let about = About {
            gate: Some(GATE_FAST_FORWARD_TRUNK),
            ..on()
        };
        return prediction("gate", detail, about);
    }
    let detail = format!("{trunk} is ahead of or diverged from {remote}/{trunk} ({fetched})");
    prediction("refuse", detail, on())
}
