//! The command `inspect`: the checked repository, its lock, its jobs and its work item.

use std::path::Path;

use workflow_core::pyfmt::os::path_text;

use super::pinned::Pinned;
use super::status::job_activity_text;
use super::{Invocation, Result, EXIT_OK};
use crate::identity::runtime_record;
use crate::job::{self, text_of, Processes};
use crate::lock::probe_lifecycle_lock;
use crate::managed_repo::{self, ManagedRepository};
use crate::milestone_branch::{merge_release_text, observation, Context};
use crate::observe::{active_jobs, activity_fields, job_activity, list_jobs, Clock};
use crate::protocol::{managed_word, PROTOCOL_MAJOR};
use crate::protocol_decision::unknown_action_ids;
use crate::runtime::evidence;
use crate::target_state::{self, WorkItemView};
use crate::telemetry::{item, last_finished, last_job_entry, last_job_text};
use crate::value::{DumpOptions, Value};

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn texts(values: impl IntoIterator<Item = String>) -> Value {
    Value::List(values.into_iter().map(Value::Str).collect())
}

fn dict(fields: Vec<(&str, Value)>) -> Value {
    Value::Dict(evidence(fields))
}

/// The fields of an object that was built here.
pub(super) fn fields(value: Value) -> Vec<(String, Value)> {
    match value {
        Value::Dict(fields) => fields,
        _ => Vec::new(),
    }
}

/// `_target_jobs`: the open jobs of the target and what each is doing.
fn target_jobs(runtime_root: &Path, root: &Path) -> Result<Vec<Value>> {
    let (processes, clock) = (Processes::system(), Clock::system());
    let target = text(path_text(root));
    let mut entries = Vec::new();
    for (record, liveness) in active_jobs(runtime_root, &processes)? {
        if record.get("target_repo") != Some(&target) {
            continue;
        }
        let of_record = |key| record.get(key).cloned().unwrap_or(Value::None);
        let mut entry = evidence(vec![
            ("job_id", of_record("job_id")),
            ("status", of_record("status")),
        ]);
        match job_activity(&record, runtime_root, None, &processes, &clock)? {
            None => {
                let shown = job_activity_text(runtime_root, &record, liveness, &processes)?;
                entry.push(("text".to_owned(), text(shown)));
            }
            Some(activity) => {
                entry.push(("text".to_owned(), text(&activity.text)));
                entry.extend(fields(activity_fields(&activity.to_dict())?));
            }
        }
        entries.push(Value::Dict(entry));
    }
    Ok(entries)
}

fn work_item_payload(item: &WorkItemView) -> Value {
    dict(vec![
        ("work_item_id", text(&item.work_item_id)),
        ("work_item_type", item.work_item_type.clone()),
        ("work_item_kind", item.work_item_kind.clone()),
        (
            "governing_workflow_version",
            item.governing_workflow_version.clone(),
        ),
        ("phase", text(&item.phase)),
        ("plan_revision", item.plan_revision.clone()),
        (
            "implementation_revision",
            item.implementation_revision.clone(),
        ),
        (
            "functional_review_round",
            item.functional_review_round.clone(),
        ),
        ("current_checkpoint_id", item.current_checkpoint_id.clone()),
        (
            "last_completed_checkpoint_id",
            item.last_completed_checkpoint_id.clone(),
        ),
        (
            "registry_complete",
            item.registry_complete.map_or(Value::None, Value::Bool),
        ),
        (
            "incomplete_children",
            texts(item.incomplete_children.iter().cloned()),
        ),
    ])
}

fn repository_block(target: &ManagedRepository) -> Result<Value> {
    let mut block = vec![
        ("root", text(path_text(&target.root))),
        ("workflow_version", text(&target.workflow_version)),
        ("profile", text(&target.profile)),
    ];
    if let Some(protocol) = &target.target_protocol {
        let digests = target.script_digests.iter().flatten();
        let digests = digests.map(|(name, digest)| (name.clone(), text(digest)));
        let unknown = unknown_action_ids(target.protocol_action_ids.as_deref())?;
        block.extend([
            ("workflow_mode", text("protocol")),
            (
                "target_protocol",
                dict(vec![
                    ("major", Value::int(PROTOCOL_MAJOR.into())),
                    ("version", text(&protocol.version)),
                    ("release", text(&protocol.release)),
                ]),
            ),
            ("script_digests", Value::Dict(digests.collect())),
            ("unknown_action_ids", texts(unknown)),
        ]);
    }
    Ok(dict(block))
}

impl Invocation<'_> {
    /// `_inspect_target`: the checks of the repository that come before every command on it.
    pub(super) fn inspect_target(&self) -> Result<ManagedRepository> {
        let repo = self.args.path("repo").unwrap_or_default();
        let manager = self.args.path("workflow_manager");
        let manager = manager.as_deref().map(Path::as_os_str);
        Ok(managed_repo::inspect(&repo, manager, self.interrupts)?)
    }

    /// `cmd_inspect`
    pub(super) fn inspect(&mut self, pinned: &Pinned) -> Result<u8> {
        let target = self.inspect_target()?;
        let snapshot = target_state::read(&target.root)?;
        let work_item = target_state::select_work_item(&snapshot, self.args.text("work_item"))?;
        let lock = probe_lifecycle_lock(&target.root)?;
        let jobs = target_jobs(pinned.runtime_root, &target.root)?;
        let records = list_jobs(pinned.runtime_root)?;
        let last = last_finished(&records, &text(path_text(&target.root)))?;
        let last_entry = last.map(last_job_entry).transpose()?;
        let branch = observation(&Context::new(&*target.root, pinned.runtime_root))?;

        if self.args.flag("json") {
            let mut view = vec![
                ("repository", repository_block(&target)?),
                (
                    "work_item",
                    work_item.map_or(Value::None, work_item_payload),
                ),
                ("lifecycle_lock", text(lock)),
            ];
            if !jobs.is_empty() {
                view.push(("jobs", Value::List(jobs)));
            }
            view.extend(last_entry.map(|last| ("last_job_telemetry", last)));
            view.push(("controller", runtime_record(pinned.identity)));
            let mut view = evidence(view);
            view.extend(fields(branch));
            self.out.json(&Value::Dict(view), &DumpOptions::DEFAULT)?;
            return Ok(EXIT_OK);
        }

        self.print_repository(&target)?;
        self.out.line(&format!("lifecycle lock: {lock}"));
        if !jobs.is_empty() {
            self.out.line("jobs:");
        }
        for job in &jobs {
            self.out.line(&format!(
                "  job {} ({}): {}",
                text_of(job, "job_id")?,
                text_of(job, "status")?,
                text_of(job, "text")?
            ));
        }
        if let Some(last) = last {
            self.out.line(&last_job_text(last)?);
        }
        match work_item {
            Some(item) => self.print_work_item(item)?,
            None => self.out.line(
                "work item: none -- no non-terminal work item exists and none was explicitly named",
            ),
        }
        self.print_branch_blocks(&branch)?;
        Ok(EXIT_OK)
    }

    fn print_repository(&mut self, target: &ManagedRepository) -> Result<()> {
        self.out.line(&format!(
            "repository: {} (Workflow {}, profile {})",
            path_text(&target.root),
            target.workflow_version,
            target.profile
        ));
        let Some(protocol) = &target.target_protocol else {
            return Ok(());
        };
        let files = || target.script_digests.iter().flatten();
        self.out.line(&format!(
            "workflow mode: protocol (protocol {}, {} {})",
            protocol.version,
            files().count(),
            managed_word(files().map(|(name, _)| name.as_str()))
        ));
        let unknown = unknown_action_ids(target.protocol_action_ids.as_deref())?;
        if !unknown.is_empty() {
            self.out.line(&format!(
                "advisory: the Workflow lists action ids this Controller release cannot launch: \
                 {}; each is blocked if it becomes the next action",
                unknown.join(", ")
            ));
        }
        Ok(())
    }

    fn print_work_item(&mut self, item: &WorkItemView) -> Result<()> {
        self.out.line(&format!(
            "work item: {} (type={} kind={} governing_workflow_version={})",
            item.work_item_id,
            item.work_item_type.py_str()?,
            item.work_item_kind.py_str()?,
            item.governing_workflow_version.py_str()?
        ));
        self.out.line(&format!("phase: {}", item.phase));
        self.out.line(&format!(
            "plan_revision={} implementation_revision={} functional_review_round={}",
            item.plan_revision.py_str()?,
            item.implementation_revision.py_str()?,
            item.functional_review_round.py_str()?
        ));
        let registry = item.registry_complete.map_or(Value::None, Value::Bool);
        self.out.line(&format!(
            "current_checkpoint_id={} last_completed_checkpoint_id={} registry_complete={}",
            item.current_checkpoint_id.py_str()?,
            item.last_completed_checkpoint_id.py_str()?,
            registry.py_str()?
        ));
        if !item.incomplete_children.is_empty() {
            let children = item.incomplete_children.join(", ");
            self.out.line(&format!("incomplete children: {children}"));
        }
        Ok(())
    }

    fn print_branch_blocks(&mut self, blocks: &Value) -> Result<()> {
        if let Some(policy) = blocks.get("repository_policy") {
            let trunk = item(policy, "trunk")?;
            self.out.line(&format!(
                "repository policy: {} ({}, sha256 {}) milestone_branches={} release={} \
                 trunk={}/{} forge={}",
                text_of(policy, "path")?,
                text_of(policy, "source")?,
                text_of(policy, "sha256")?,
                text_of(policy, "milestone_branches_enabled")?,
                text_of(policy, "release_enabled")?,
                text_of(trunk, "remote")?,
                text_of(trunk, "branch")?,
                text_of(policy, "forge_repository")?
            ));
        }
        let Some(binding) = blocks.get("milestone_branch") else {
            return Ok(());
        };
        let is_true = |block: &Value, key| -> Result<bool> { Ok(job::get(block, key)?.truthy()) };
        let request = match item(binding, "pr")? {
            Value::None => "no pull request".to_owned(),
            pr => format!(
                "pull request #{} {}{}",
                text_of(pr, "number")?,
                text_of(pr, "url")?,
                if is_true(pr, "draft")? {
                    " (draft)"
                } else {
                    ""
                }
            ),
        };
        let drift = match item(binding, "last_observation")? {
            Value::None => "not observed yet".to_owned(),
            observed => format!(
                "{} ({} behind the trunk), observed {}",
                if is_true(observed, "fresh")? {
                    "fresh"
                } else {
                    "behind"
                },
                text_of(observed, "behind")?,
                text_of(observed, "observed_at")?
            ),
        };
        self.out.line(&format!(
            "milestone branch: {} for {} ({}), branch point {}, {request}, {drift}{}",
            text_of(binding, "branch")?,
            text_of(binding, "work_item_id")?,
            text_of(binding, "state")?,
            text_of(binding, "branch_point")?,
            merge_release_text(binding)?
        ));
        Ok(())
    }
}
