//! What the step tells the Workflow: the `functional_evidence` input of an entry, the outcome, and
//! the findings text.

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::py_name;
use workflow_core::pyfmt::{py_strip, splitlines};

use super::checklist::Flow;
use super::results::{log_excerpt, Entry, LOG_EXCERPT_CHARS};
use super::{
    string, ENVIRONMENT_LIMITED, FINDINGS, REASON_DEFECT, REASON_ENVIRONMENT, RECORDED,
    STATUS_FAILED,
};
use crate::runtime::evidence;
use crate::value::Value;

pub fn run_ref(job_id: &str) -> String {
    format!("controller:{job_id}")
}

/// What a run's documents name besides its entries.
#[derive(Clone, Copy, Debug)]
pub struct Run<'a> {
    pub head: &'a str,
    pub checklist_blob: &'a str,
    pub job_id: &'a str,
}

/// The Workflow's `functional_evidence` input for `entry`: exactly the eight keys of its schema.
pub fn evidence_input(entry: &Entry, run: Run, ran_at: &str, version: &str) -> Value {
    let mut summary = vec![
        ("text", string(&entry.summary)),
        ("checklist_blob", string(run.checklist_blob)),
    ];
    summary.extend(entry.reason.iter().map(|reason| ("reason", string(reason))));
    summary.extend(entry.rerun.iter().map(|rerun| ("rerun", string(rerun))));
    Value::Dict(evidence(vec![
        ("flow_id", string(&entry.flow_id)),
        ("status", string(&entry.status)),
        ("head", string(run.head)),
        ("ran_at", string(ran_at)),
        ("summary", Value::Dict(evidence(summary))),
        ("log_digest", string(&entry.log_digest)),
        ("run_ref", string(run_ref(run.job_id))),
        ("reporter", string(format!("workflow-controller {version}"))),
    ]))
}

fn failed_for<'a>(entries: &'a [Entry], reason: &str) -> Vec<&'a Entry> {
    let failed =
        |entry: &&Entry| entry.status == STATUS_FAILED && entry.reason.as_deref() == Some(reason);
    entries.iter().filter(failed).collect()
}

pub fn defect_entries(entries: &[Entry]) -> Vec<&Entry> {
    failed_for(entries, REASON_DEFECT)
}

pub fn environment_entries(entries: &[Entry]) -> Vec<&Entry> {
    failed_for(entries, REASON_ENVIRONMENT)
}

/// The outcome of the recorded entries: a defect comes before a limit of the environment.
pub fn outcome_of(entries: &[Entry]) -> &'static str {
    if !defect_entries(entries).is_empty() {
        FINDINGS
    } else if !environment_entries(entries).is_empty() {
        ENVIRONMENT_LIMITED
    } else {
        RECORDED
    }
}

/// A fence that no run of backticks in `text` can close.
fn fence_for(text: &str) -> String {
    let runs = text.split(|c| c != '`').map(str::len);
    "`".repeat(runs.max().unwrap_or_default().max(2) + 1)
}

/// The findings document for `/apply-functional-review`: each flow that failed as a defect, with the
/// tester's summary and the end of its log. `None` when there is none.
pub fn findings_text(
    entries: &[Entry],
    flows: &[Flow],
    run: Run,
) -> Result<Option<String>, WorkflowError> {
    let defects = defect_entries(entries);
    if defects.is_empty() {
        return Ok(None);
    }
    let mut text = format!(
        "# Functional review findings (automated tester)\n\nTested head: {}\nChecklist blob: {}\nRun: {}\n\n\
         The Controller's independent tester ran the checklist in an isolated sandbox. Each flow below failed as a \
         product defect.\n",
        run.head,
        run.checklist_blob,
        run_ref(run.job_id)
    );
    for entry in defects {
        let flow = flows.iter().rfind(|flow| flow.flow_id == entry.flow_id);
        let first = flow.and_then(|flow| splitlines(&flow.text, false).into_iter().next());
        let title = py_strip(first.unwrap_or_default());
        let excerpt = log_excerpt(entry, LOG_EXCERPT_CHARS)?;
        let excerpt = excerpt.trim_matches('\n');
        let fence = fence_for(excerpt);
        let label = flow.map_or("?", |flow| &flow.label);
        text += &format!("\n## {} ({label}): failed\n\n", entry.flow_id);
        if !title.is_empty() {
            text += &format!("Flow: {title}\n\n");
        }
        text += &format!(
            "Tester summary: {}\n\nLog excerpt:\n\n{fence}text\n{excerpt}\n{fence}\n",
            entry.summary
        );
    }
    Ok(Some(text))
}

/// An entry as the job records and `explain` show it.
pub fn as_mapping(entry: &Entry) -> Value {
    Value::Dict(evidence(vec![
        ("flow_id", string(&entry.flow_id)),
        ("status", string(&entry.status)),
        ("reason", entry.reason.as_ref().map_or(Value::None, string)),
        ("summary", string(&entry.summary)),
        ("log", string(py_name(&entry.log_path))),
        ("log_digest", string(&entry.log_digest)),
    ]))
}
