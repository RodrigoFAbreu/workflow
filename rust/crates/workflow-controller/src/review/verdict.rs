//! The stages of a review, the values of a bundle and the check of a verdict's header.

use std::collections::HashSet;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::{is_space, py_repr_str, py_strip, splitlines};

use super::{refuse, Result};
use crate::value::Value;

/// One external review stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stage {
    pub name: &'static str,
    pub phase: &'static str,
    pub reviewer_role: &'static str,
    /// The key of the manifest that holds the stage's revision, and its label in a verdict.
    pub revision_key: &'static str,
    pub revision_label: &'static str,
    /// The role of the stage's local reviewer.
    pub local_role: &'static str,
}

pub static STAGES: [Stage; 2] = [
    Stage {
        name: "plan",
        phase: "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
        reviewer_role: "MANUAL_EXTERNAL_PLAN_REVIEW",
        revision_key: "plan_revision",
        revision_label: "Plan revision reviewed:",
        local_role: "LOCAL_MODEL_PLAN_REVIEW",
    },
    Stage {
        name: "implementation",
        phase: "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
        reviewer_role: "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
        revision_key: "implementation_revision",
        revision_label: "Implementation revision reviewed:",
        local_role: "LOCAL_MODEL_IMPLEMENTATION_REVIEW",
    },
];

/// The stage of this name, or Python's `KeyError`.
pub fn stage(name: &str) -> Result<&'static Stage, WorkflowError> {
    let mut stages = STAGES.iter();
    stages
        .find(|stage| stage.name == name)
        .ok_or_else(|| WorkflowError::builtin("KeyError", py_repr_str(name)))
}

pub const STATUSES: [&str; 3] = ["APPROVE", "REVISE", "BLOCK"];

/// The label of a verdict's status line.
const STATUS: &str = "Status:";

/// Names with their texts, in order; no name is there twice.
pub type Fields = Vec<(String, String)>;

/// The text under `name`, empty when there is none.
pub(super) fn text_of<'a>(fields: &'a [(String, String)], name: &str) -> &'a str {
    let mut fields = fields.iter();
    fields.find(|(key, _)| key == name).map_or("", |(_, v)| v)
}

/// The lines before the first `## ` heading.
pub(super) fn preamble(text: &str) -> impl Iterator<Item = &str> {
    splitlines(text, false)
        .into_iter()
        .take_while(|line| !line.starts_with("## "))
}

/// The `key: value` lines of a bundle's `MANIFEST.md` before its first `## ` heading. The first line
/// of a key counts.
pub fn parse_manifest(text: &str) -> Fields {
    let mut seen = HashSet::new();
    preamble(text)
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| !key.is_empty() && key.bytes().all(|b| matches!(b, b'a'..=b'z' | b'_')))
        .filter(|(key, _)| seen.insert(*key))
        .map(|(key, value)| (key.to_owned(), py_strip(value).to_owned()))
        .collect()
}

/// The keys of the manifest and their labels in a verdict; the stage adds its revision.
pub const HEADER_TABLE: [(&str, &str); 5] = [
    ("bundle_id", "Reviewed bundle ID:"),
    ("base_commit", "Reviewed base commit:"),
    ("work_item_id", "Work item:"),
    ("review_content_id", "Reviewed review content ID:"),
    ("review_content_id", "Reviewed review_content_id:"),
];

/// The exact header of a verdict for this bundle, by label. `family` is that of the model that
/// reviews. A value that the manifest does not have refuses.
pub fn expected_headers(
    manifest: &[(String, String)],
    stage: &Stage,
    model: &str,
    family: &str,
) -> Result<Fields> {
    let mut expected = Fields::new();
    let revision = (stage.revision_key, stage.revision_label);
    for (key, label) in HEADER_TABLE.into_iter().chain([revision]) {
        let value = text_of(manifest, key);
        if value.is_empty() {
            let message = format!("the bundle's MANIFEST.md has no {} line", py_repr_str(key));
            let evidence = vec![
                ("check", Value::Str("manifest".into())),
                ("entry", Value::Str(key.into())),
            ];
            return Err(refuse(message, evidence));
        }
        expected.push((label.to_owned(), value.to_owned()));
    }
    expected.push(("Reviewer role:".to_owned(), stage.reviewer_role.to_owned()));
    expected.push(("Reviewer model:".to_owned(), format!("{family}/{model}")));
    Ok(expected)
}

/// A line of the header that is missing, repeated or wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderMismatch {
    pub label: String,
    pub expected: String,
    /// The value of each line with the label.
    pub found: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerdictCheck {
    /// One of [`STATUSES`].
    pub status: Option<String>,
    pub mismatches: Vec<HeaderMismatch>,
}

impl VerdictCheck {
    pub fn ok(&self) -> bool {
        self.status.is_some() && self.mismatches.is_empty()
    }
}

/// Compares the lines before the verdict's first `## ` heading with `expected`: each label must be
/// there once, with exactly its value.
pub fn verify_verdict(text: &str, expected: &[(String, String)]) -> VerdictCheck {
    let header: Vec<&str> = preamble(text).collect();
    // What follows a label, for each line that starts with it.
    let values = |label: &str| -> Vec<String> {
        let lines = header.iter().filter_map(|line| line.strip_prefix(label));
        lines.map(|value| py_strip(value).to_owned()).collect()
    };
    let mut statuses = values(STATUS);
    statuses.retain(|status| !status.is_empty());
    let status = match &statuses[..] {
        [status] if STATUSES.contains(&status.as_str()) => Some(status.clone()),
        _ => None,
    };
    let mut mismatches = Vec::new();
    for (label, wanted) in expected {
        let found = values(label);
        if found != [wanted.as_str()] {
            mismatches.push(HeaderMismatch {
                label: label.clone(),
                expected: wanted.clone(),
                found,
            });
        }
    }
    if status.is_none() {
        mismatches.push(HeaderMismatch {
            label: STATUS.to_owned(),
            expected: STATUSES.join("|"),
            found: statuses,
        });
    }
    VerdictCheck { status, mismatches }
}

/// What the one retry tells the reviewer.
pub fn mismatch_note(check: &VerdictCheck) -> String {
    let mut lines = vec![
        "Your previous verdict's header lines did not equal the required values. Rewrite the \
         verdict with these header lines exactly, character for character:"
            .to_owned(),
    ];
    let (status, others): (Vec<_>, Vec<_>) =
        check.mismatches.iter().partition(|m| m.label == STATUS);
    lines.extend(
        others
            .iter()
            .map(|m| format!("- {} {}", m.label, m.expected)),
    );
    if !status.is_empty() {
        lines.push("- Status: APPROVE, REVISE or BLOCK, exactly one line".to_owned());
    }
    lines.join("\n")
}

/// The value of a `name: value` line that is one word: `name:\s*(\S+)\s*`.
pub(super) fn word_after<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let word = py_strip(line.strip_prefix(name)?.strip_prefix(':')?);
    (!word.is_empty() && !word.contains(is_space)).then_some(word)
}
