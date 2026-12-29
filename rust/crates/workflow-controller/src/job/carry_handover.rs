//! Whether the last review of the implementer is complete, from the landed commits alone.
//!
//! The Workflow closes it with a commit of its own, the generation record. The checks here are the ones
//! that the Workflow makes of such a commit, read with plain Git: no script of the target runs.

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::{py_split_ws, py_strip};
use workflow_platform::process::Interrupts;

use super::carry_gate::{below, field, text_of};
use super::{current_head, string, Fields, JobError, Result};
use crate::decision::in_set;
use crate::evidence::{self, RecordRole, STATE_REL_PATH};
use crate::pynum::Num;
use crate::value::Value;
use crate::version::GitText;

/// The phase that the record moves the work item to, by the version that governs it.
const TARGET_PHASE_2_2: &str = "AWAITING_LOCAL_IMPLEMENTATION_REVIEW";
const TARGET_PHASE: &str = "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW";

/// The fields of the work item that a record may change. One that recovers an earlier record leaves the
/// last two alone.
const RECORD_FIELDS: [&str; 10] = [
    "phase",
    "state_revision",
    "last_transition",
    "implementation_review_stages",
    "gate_evidence",
    "reopenings",
    "optional_findings",
    "review_round_counts",
    "reviewed_implementation_head",
    "implementation_revision",
];
const RECOVERED_FIELDS: usize = 8;

/// The phases that a record which recovers an earlier one may follow.
const RECOVERED_SOURCE_PHASES: [&str; 6] = [
    "SELF_REVIEWING_IMPLEMENTATION",
    "APPLYING_REVIEW_FEEDBACK",
    "AWAITING_FUNCTIONAL_REVIEW",
    "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW",
    "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
    "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
];

/// The managed repository, read with Git.
#[derive(Clone, Copy)]
struct Repository<'a> {
    root: &'a Path,
    interrupts: &'a Interrupts,
}

impl Repository<'_> {
    /// Reads unless a Ctrl-C is pending. One that comes during the reading reaches Git too, so what was
    /// read then says nothing.
    fn read<T>(&self, read: impl FnOnce(&Path) -> Result<T, WorkflowError>) -> Result<T> {
        self.interrupts.check()?;
        let found = read(self.root);
        self.interrupts.check()?;
        found.map_err(JobError::Raised)
    }

    fn git(&self, args: &[&str]) -> Result<GitText> {
        self.read(|root| evidence::run_git(root, args, None))
    }

    /// The commits of a range, along first parents and newest first; none when Git cannot say.
    /// `more` are options; the range, which may come from a record, is never one.
    fn commits(&self, more: &[&str], range: &str) -> Result<Vec<String>> {
        let mut args = vec!["log", "--first-parent", "--format=%H"];
        args.extend(more);
        args.extend(["--end-of-options", range, "--"]);
        let listed = self.git(&args)?;
        Ok(match listed.returncode {
            0 => words(&listed.stdout),
            _ => Vec::new(),
        })
    }

    fn work_item(&self, id: &str, commit: &str) -> Result<Option<Value>> {
        self.read(|root| evidence::committed_work_item(root, id, commit))
    }

    fn trailers(&self, commit: &str) -> Result<Option<evidence::Trailers>> {
        self.read(|root| evidence::commit_trailers(root, commit))
    }

    /// The work item's generation record that was the current one at a commit. The text is searched as it
    /// is written, whatever `grep.patternType` says.
    fn record_at(&self, work_item_id: &str, commit: &str) -> Result<Option<String>> {
        let named = format!("Workflow-Bundle-Generation-Record: {work_item_id}/");
        for commit in self.commits(&["--fixed-strings", "--grep", &named], commit)? {
            let trailers = self.trailers(&commit)?;
            if evidence::bundle_generation_record_role(trailers.as_ref(), work_item_id).is_some() {
                return Ok(Some(commit));
            }
        }
        Ok(None)
    }
}

fn words(text: &str) -> Vec<String> {
    py_split_ws(text).into_iter().map(str::to_owned).collect()
}

fn entries<'a>(state: &'a Value, key: &str) -> &'a [(String, Value)] {
    match state.get(key) {
        Some(Value::Dict(entries)) => entries,
        _ => &[],
    }
}

/// The keys of two tables whose values differ, or that only one of them has.
fn changed<'a>(before: &'a [(String, Value)], after: &'a [(String, Value)]) -> Vec<&'a str> {
    let value = |table: &'a [(String, Value)], key: &str| {
        let found = table.iter().find(|(name, _)| name == key);
        found.map(|(_, value)| value)
    };
    let mut changed: Vec<&str> = before
        .iter()
        .chain(after)
        .map(|(key, _)| key.as_str())
        .filter(|key| value(before, key) != value(after, key))
        .collect();
    changed.sort_unstable();
    changed.dedup();
    changed
}

/// Whether a commit changes only this work item in the state file, and there only what a record of its
/// role may change. An ordinary one must move the phase itself.
fn is_legal_record(
    repository: Repository,
    commit: &str,
    work_item_id: &str,
    role: RecordRole,
) -> Result<bool> {
    let state = |commit: &str| repository.read(|root| evidence::committed_state(root, commit));
    let (Some(before), Some(after)) = (state(&format!("{commit}^"))?, state(commit)?) else {
        return Ok(false);
    };
    let (Value::Dict(top_before), Value::Dict(top_after)) = (&before, &after) else {
        return Ok(false);
    };
    let (items_before, items_after) = (
        entries(&before, "work_items"),
        entries(&after, "work_items"),
    );
    let is_elsewhere = |keys: Vec<&str>, own: &str| keys.iter().any(|key| *key != own);
    if is_elsewhere(changed(top_before, top_after), "work_items")
        || is_elsewhere(changed(items_before, items_after), work_item_id)
    {
        return Ok(false);
    }
    let item = |state: &Value| state.get("work_items")?.get(work_item_id).cloned();
    let (Some(Value::Dict(item_before)), Some(Value::Dict(item_after))) =
        (item(&before), item(&after))
    else {
        return Ok(false);
    };
    let fields = changed(&item_before, &item_after);
    let allowed = match role {
        RecordRole::Ordinary => &RECORD_FIELDS[..],
        RecordRole::Recovered => &RECORD_FIELDS[..RECOVERED_FIELDS],
    };
    if fields.is_empty() || !fields.iter().all(|field| allowed.contains(field)) {
        return Ok(false);
    }
    match role {
        RecordRole::Ordinary => Ok(fields.contains(&"phase")),
        RecordRole::Recovered => {
            let phase = item_before.iter().find(|(key, _)| key == "phase");
            let phase = phase.map_or(&Value::None, |(_, phase)| phase);
            Ok(in_set(phase, &RECOVERED_SOURCE_PHASES)?)
        }
    }
}

/// Whether the landed commits hold the work item's generation record and the work item is at the phase that
/// it leads to. Such a commit changes only the state file. An ordinary record raises the
/// `implementation_revision`; one that recovers the record before the landing leaves it and names that
/// record.
pub(super) fn self_review_handover(
    fields: &Fields,
    record: &Value,
    root: &Path,
    interrupts: &Interrupts,
) -> Result<bool> {
    let repository = Repository { root, interrupts };
    let work_item_id = &text_of(record, "work_item_id")?;
    let base = below(record, "codex_carry", "base_commit")?;
    let Some(head) = current_head(root, interrupts)?.filter(|_| base.truthy()) else {
        return Ok(false);
    };
    let Some(landed_item) = repository.work_item(work_item_id, &head)? else {
        return Ok(false);
    };
    let version = landed_item.get("governing_workflow_version");
    let version = version.unwrap_or(&Value::None).py_str();
    let target = match version.map_err(JobError::Raised)?.as_str() {
        "2.2" => TARGET_PHASE_2_2,
        _ => TARGET_PHASE,
    };
    let target = Some(string(target));
    if Some(field(fields, "observed_phase_after")) != target.as_ref() {
        return Ok(false);
    }
    let base = base.py_str().map_err(JobError::Raised)?;
    let landed = repository.commits(&[], &format!("{base}..{head}"))?;
    if landed.is_empty() {
        return Ok(false);
    }
    let record_at_base = repository.record_at(work_item_id, &base)?;
    for commit in &landed {
        let trailers = repository.trailers(commit)?;
        let role = evidence::bundle_generation_record_role(trailers.as_ref(), work_item_id);
        let Some(role) = role else {
            continue;
        };
        let show = ["show", "--no-renames", "--name-only", "--format=", commit];
        let touched = repository.git(&show)?;
        if touched.returncode != 0 || words(&touched.stdout) != [STATE_REL_PATH] {
            continue;
        }
        let before = repository.work_item(work_item_id, &format!("{commit}^"))?;
        let after = repository.work_item(work_item_id, commit)?;
        let (Some(before), Some(after)) = (before, after) else {
            continue;
        };
        if after.get("phase") != target.as_ref()
            || !is_legal_record(repository, commit, work_item_id, role)?
        {
            continue;
        }
        let revision = |item: &Value| item.get("implementation_revision").cloned();
        let (before, after) = (revision(&before), revision(&after));
        let is_complete = match role {
            RecordRole::Ordinary => is_raised(before.as_ref(), after.as_ref()),
            RecordRole::Recovered => {
                let named = trailers
                    .as_ref()
                    .and_then(|it| it.get("Workflow-Supersedes"));
                let named = format!("{}^{{commit}}", named.map_or("", String::as_str));
                let named = repository.git(&["rev-parse", "--verify", "--quiet", &named])?;
                let or_none = |value: Option<Value>| value.unwrap_or(Value::None);
                let is_named = |record: &String| py_strip(&named.stdout) == record;
                named.returncode == 0
                    && record_at_base.as_ref().is_some_and(is_named)
                    && or_none(before) == or_none(after)
            }
        };
        if is_complete {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a revision is an integer above the one before, which counts as 0 when it is none.
fn is_raised(before: Option<&Value>, after: Option<&Value>) -> bool {
    let integer = |value: Option<&Value>| match value {
        Some(Value::Int(revision)) => Some(Num::Int(revision.clone())),
        _ => None,
    };
    let before = integer(before).unwrap_or_else(|| Num::from(0));
    let is_above = |after: Num| after.compare(&before) == Some(std::cmp::Ordering::Greater);
    integer(after).is_some_and(is_above)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repository with a commit for each of these messages.
    fn with_repository(settings: &[&str], messages: &[String], look: impl FnOnce(Repository)) {
        let name = format!("wc-c45-records-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            let who = [
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgSign=false",
            ];
            let done = evidence::run_git(&root, &[&who[..], args].concat(), None).unwrap();
            assert_eq!(done.returncode, 0, "{}", done.stderr);
        };
        git(&["init", "-q"]);
        git(&[&["config"][..], settings].concat());
        for message in messages {
            git(&[
                "commit",
                "-q",
                "--allow-empty",
                "--no-verify",
                "-m",
                message,
            ]);
        }
        look(Repository {
            root: &root,
            interrupts: &Interrupts::never(),
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn message(id: &str) -> String {
        format!("record\n\nWorkflow-Bundle-Generation-Record: {id}/1\nWorkflow-Work-Item: {id}")
    }

    #[test]
    fn a_record_is_searched_by_its_exact_text_and_a_revision_is_no_option() {
        let ids = ["a[b", "a*b", "a+b", "a.b", "wi-1"];
        let messages: Vec<String> = ids.map(message).to_vec();
        for kind in ["default", "extended", "perl"] {
            with_repository(&["grep.patternType", kind], &messages, |repository| {
                let commits = repository.commits(&[], "HEAD").unwrap();
                for (id, commit) in ids.iter().zip(commits.iter().rev()) {
                    let found = repository.record_at(id, "HEAD").unwrap();
                    assert_eq!(found.as_ref(), Some(commit), "{kind} {id}");
                }
                let written = repository.root.join("written");
                let option = format!("--output={}", written.display());
                assert!(repository.commits(&[], &option).unwrap().is_empty());
                assert!(!written.exists());
            });
        }
    }
}
