//! The way in: the commit of a pending entry, and the files into a new clone.

use std::path::Path;

use workflow_platform::process::Interrupts;

use super::block::{advance, put, CARRIED_IN, PREPARING};
use super::member::{collect_in, managed_digests, CarriedIn};
use super::{
    check_dirty, document, entry_digest, head as first_of, optional, refused, string, strings,
    with_runners, CarrySet, CarryStop, Cause, Persist, Result, Runners, Steps, STATE_PATH,
};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::{self as tree, Prepared};
use crate::gitrepo::{self, Runner};
use crate::protocol::Digests;
use crate::review_recorder;
use crate::runtime::{remove_tree, write_bytes, write_carried_file, Raised};
use crate::usage::index;
use crate::value::Value;
use crate::workflow_contract::QueryError;

/// Lets the Workflow commit a pending entry of the applied review, and gives the commit to clone: the one
/// it made, or `pre_step_head` when there was nothing to commit. The new commit must have that one as its
/// only parent and be the managed branch.
pub fn commit_pending(
    root: &Path,
    work_item_id: &str,
    pre_step_head: &str,
    digests: Option<&Digests>,
    interrupts: &Interrupts,
) -> Result<String> {
    commit_pending_with(root, work_item_id, pre_step_head, digests, None, interrupts)
}

/// [`commit_pending`] with the runs of its Git commands as an argument.
pub fn commit_pending_with(
    root: &Path,
    work_item_id: &str,
    pre_step_head: &str,
    digests: Option<&Digests>,
    runner: Option<&Runner>,
    interrupts: &Interrupts,
) -> Result<String> {
    let failed = |message, evidence| refused(Cause::CommitPendingFailed, message, evidence);
    let options = review_recorder::Options {
        timeout: None,
        interrupts,
    };
    let result = match review_recorder::commit_pending(root, work_item_id, digests, options) {
        Ok(result) => result,
        Err(QueryError::Refused(error)) => {
            let message = format!(
                "the pending feedback entry could not be committed: {}",
                error.message
            );
            let evidence = vec![("reason", string(error.kind.class_name()))];
            return Err(failed(message, evidence));
        }
        Err(QueryError::Raised(error)) => return Err(error.into()),
        Err(QueryError::Interrupted) => return Err(CarryStop::Interrupted),
    };
    if !result.ok {
        let message = format!(
            "the Workflow refused to commit the pending entry ({}): {}",
            result.cause.py_str()?,
            result.message.py_str()?
        );
        let evidence = vec![
            ("reason", result.cause),
            ("workflow_class", result.workflow_class),
        ];
        return Err(failed(message, evidence));
    }
    let committed = result.values.iter().find(|(key, _)| key == "committed");
    let Some((_, committed)) = committed.filter(|(_, commit)| commit.truthy()) else {
        return Ok(pre_step_head.to_owned());
    };
    let committed = committed.py_str()?;
    let steps = Steps(interrupts);
    let read = || {
        let parents = steps.finish(|| gitrepo::commit_parents(root, &committed, runner))?;
        let head = steps.finish(|| gitrepo::head_state(root, runner, true))?;
        let branch = match head.branch {
            Some(branch) => {
                let name = format!("refs/heads/{branch}");
                steps.finish(|| gitrepo::ref_commit(root, &name, runner, true))?
            }
            None => None,
        };
        Ok((parents, branch))
    };
    let (parents, branch) = read().map_err(|stop: CarryStop| {
        stop.or_refused(|error| {
            let message = format!("the commit could not be read: {}", error.message);
            let evidence = vec![
                ("detail", string("unreadable")),
                ("commit", string(committed.as_str())),
            ];
            failed(message, evidence)
        })
    })?;
    if parents != [pre_step_head] || branch.as_deref() != Some(committed.as_str()) {
        let message = format!(
            "the commit {committed} is not the only step from {pre_step_head} on the managed branch"
        );
        let evidence = vec![
            ("detail", string("branch_moved")),
            ("commit", string(committed)),
            ("parents", strings(&parents)),
            ("branch_commit", optional(branch)),
            ("pre_step_head", string(pre_step_head)),
        ];
        return Err(failed(message, evidence));
    }
    Ok(committed)
}

/// Removes the clone and the carry's own files. The failures are given as text.
pub fn remove_carry(layout: &WorkerLayout) -> Option<String> {
    let removed =
        ["tree", "carry"].map(|name| remove_tree(layout.runtime_root(), layout.rel(&[name]), &[]));
    let failures = removed.into_iter().filter_map(Result::err);
    let failures: Vec<String> = failures
        .map(|error| format!("{}: {error}", error.class_name()))
        .collect();
    (!failures.is_empty()).then(|| failures.join("; "))
}

/// Makes the clone and writes the set into it.
///
/// Before there is a clone, a dirty path outside the set and a file that may not go in are refused, and
/// the block is stored at `preparing`. At the end it is stored at `carried_in`, with the digest of each
/// file. When anything fails after the clone was made, or a Ctrl-C ends it, the clone is removed.
pub fn carry_in(
    root: &Path,
    layout: &WorkerLayout,
    set: &CarrySet,
    block: &mut Value,
    persist: &mut Persist,
    interrupts: &Interrupts,
) -> Result<Prepared> {
    with_runners(&layout.base(), |runners| {
        carry_in_with(root, layout, set, block, persist, runners, interrupts)
    })
}

/// [`carry_in`] with the runs of its Git commands as an argument.
pub fn carry_in_with(
    root: &Path,
    layout: &WorkerLayout,
    set: &CarrySet,
    block: &mut Value,
    persist: &mut Persist,
    runners: &Runners,
    interrupts: &Interrupts,
) -> Result<Prepared> {
    let dirty = check_dirty(root, set, runners.managed, interrupts)?;
    let runtime_root = Some(layout.runtime_root());
    let carried = collect_in(root, set, runners.managed, runtime_root, interrupts)?;
    advance(block, persist, PREPARING, Vec::new())?;
    let base = index(block, "base_commit")?.py_str()?;
    let options = tree::Options {
        allow_dirty: Some(&set.named),
        ..tree::Options::default()
    };
    let of_tree = tree::Runners {
        managed: runners.quiet,
        clone: runners.clone,
    };
    let prepared = tree::prepare_with(root, layout, &base, &options, &of_tree, interrupts)?;
    let steps = Steps(interrupts);
    let filled = fill(
        root, layout, set, &carried, &prepared, block, runners, steps,
    );
    let done = filled.and_then(|mut fields| {
        fields.push(("dirty_at_start", strings(&dirty)));
        fields.push(("state_entry_in_sha256", state_entry(&carried, set)));
        advance(block, persist, CARRIED_IN, fields)
    });
    done.map_err(|stop| {
        remove_carry(layout);
        match stop {
            CarryStop::Raised(error)
                if matches!(error, Raised::Refusal(_)) || error.is_a("OSError") =>
            {
                let message = format!("a member could not be carried into the clone: {error}");
                let evidence = vec![("detail", string("kind"))];
                refused(Cause::MemberRefused, message, evidence)
            }
            other => other,
        }
    })?;
    Ok(prepared)
}

/// Writes the files into the clone, and gives what the block records of them.
#[allow(clippy::too_many_arguments, reason = "one step of `carry_in_with`")]
fn fill(
    root: &Path,
    layout: &WorkerLayout,
    set: &CarrySet,
    carried: &CarriedIn,
    prepared: &Prepared,
    block: &mut Value,
    runners: &Runners,
    steps: Steps,
) -> Result<Vec<(&'static str, Value)>> {
    let clone = &prepared.path;
    let mut added = steps.run(|| gitrepo::intent_to_add_paths(root, runners.managed, true))?;
    added.retain(|path| set.is_named(path));
    for file in &carried.files {
        steps.check()?;
        write_carried_file(clone, &file.rel, &file.member.data, file.member.mode)?;
    }
    steps.run(|| gitrepo::add_intent_to_add(clone, &added, Some(runners.clone)))?;
    let state = carried.get(STATE_PATH).filter(|_| set.is_named(STATE_PATH));
    if let Some(state) = state {
        let copy = layout.rel(&["carry", "state_in.json"]);
        write_bytes(layout.runtime_root(), copy, &state.member.data)?;
    }
    let quiet = Some(runners.quiet);
    let mut recorded = prepared.to_value();
    let head = steps.run(|| gitrepo::head_state(clone, quiet, true))?;
    put(&mut recorded, "head", optional(head.commit));
    let refs = steps.run(|| gitrepo::clone_refs(clone, quiet))?;
    put(&mut recorded, "refs", strings(&refs));
    put(block, "clone", recorded);
    let managed = managed_digests(root, set)?;
    let is_moved = |(rel, digest): &&(String, Value)| {
        let was = carried.get(rel).map(|file| string(file.digest.as_str()));
        rel != STATE_PATH && *digest != was.unwrap_or(Value::None)
    };
    let moved = managed.iter().filter(is_moved);
    let moved: Vec<String> = moved.map(|(rel, _)| rel.clone()).collect();
    if !moved.is_empty() {
        let first = first_of(&moved);
        let message = format!(
            "the managed repository's members changed while they were carried in: {}",
            first.join(", ")
        );
        let evidence = vec![("paths", strings(&first))];
        return Err(refused(Cause::ManagedChanged, message, evidence));
    }
    Ok(vec![
        ("in_digests", carried.digests()),
        ("intent_to_add", strings(&added)),
        ("managed", Value::Dict(managed)),
        (
            "state_in_sha256",
            state.map_or(Value::None, |state| string(state.digest.as_str())),
        ),
    ])
}

/// The digest of the work item's entry in the state file that went in. Without one there is nothing to
/// compare later.
fn state_entry(carried: &CarriedIn, set: &CarrySet) -> Value {
    let digest = carried.get(STATE_PATH).and_then(|state| {
        let state = document(&state.member.data).ok()?;
        let entry = index(index(&state, "work_items").ok()?, &set.work_item_id).ok()?;
        entry_digest(entry).ok()
    });
    optional(digest)
}
