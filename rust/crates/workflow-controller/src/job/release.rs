//! Whether the target still runs the Workflow that a step was admitted under.

use std::collections::BTreeSet;
use std::path::Path;

use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupts;

use super::{dict, error_dict, string, strings, JobError, Result};
use crate::errors::{ControllerError, ErrorKind};
use crate::managed_repo::{installed_workflow_version, ManagedRepository};
use crate::milestone_branch::Outcome as Preflight;
use crate::protocol::{self, Digests};
use crate::runtime::{evidence, Raised};
use crate::value::Value;

/// Why the installed release is unknown.
#[derive(Clone, Debug)]
pub struct ManifestError {
    pub code: &'static str,
    pub message: String,
}

impl ManifestError {
    pub(super) fn value(&self) -> Value {
        dict(vec![
            ("code", string(self.code)),
            ("message", string(&self.message)),
        ])
    }
}

/// The release that the installation record names now, or why it names none.
pub fn installed_release(root: &Path) -> Result<Result<String, ManifestError>> {
    match installed_workflow_version(root) {
        Ok(release) => Ok(Ok(release)),
        Err(Raised::Refusal(e))
            if e.kind.is_a(ErrorKind::UnmanagedRepositoryError)
                || e.kind.is_a(ErrorKind::MalformedInstallationManifestError) =>
        {
            Ok(Err(ManifestError {
                code: e.kind.code(),
                message: e.message,
            }))
        }
        Err(error) => Err(error.into()),
    }
}

/// The identity that the target's protocol script gives now. `Err` inside: it gives none, which
/// counts as a change.
pub(super) fn identity_now(
    root: &Path,
    interrupts: &Interrupts,
) -> Result<Result<protocol::Identity, ControllerError>> {
    answered(protocol::identity(root, protocol::Options::new(interrupts)))
}

/// Keeps apart the protocol's failures, which a job records, from every other error.
pub(super) fn answered<T>(result: Result<T>) -> Result<Result<T, ControllerError>> {
    match result {
        Ok(answer) => Ok(Ok(answer)),
        Err(JobError::Refused(e))
            if e.kind.is_a(ErrorKind::WorkflowProtocolFailedError)
                || e.kind.is_a(ErrorKind::WorkflowProtocolUnsupportedError) =>
        {
            Ok(Err(e))
        }
        Err(error) => Err(error),
    }
}

/// The keys, sorted, whose digest differs between a kept map and the one of now. An absent key is
/// equal to a `None`.
pub(super) fn changed_scripts<'a>(kept: &'a [(String, Value)], now: &'a Digests) -> Vec<&'a str> {
    let keys: BTreeSet<&str> = kept
        .iter()
        .map(|(key, _)| key)
        .chain(now.keys())
        .map(String::as_str)
        .collect();
    let kept_as = |key: &str| {
        kept.iter()
            .find(|(k, _)| k == key)
            .map(|(_, digest)| digest)
    };
    let same = |key: &str| match (kept_as(key), now.get(key)) {
        (Some(Value::Str(kept)), Some(now)) => kept == now,
        (None | Some(Value::None), None) => true,
        _ => false,
    };
    keys.into_iter().filter(|key| !same(key)).collect()
}

/// The managed scripts of `root` that are not those of the `kept` map now, read without running any;
/// none when they cannot be read.
pub(super) fn changed_since(root: &Path, kept: &[(String, Value)]) -> Result<Vec<String>> {
    let now = protocol::managed_digests(root)?;
    let changed = now.iter().flat_map(|now| changed_scripts(kept, now));
    Ok(changed.map(str::to_owned).collect())
}

/// `; managed scripts changed: a, b`, or nothing.
pub(super) fn changed_text<S: AsRef<str>>(changed: &[S]) -> String {
    if changed.is_empty() {
        return String::new();
    }
    let changed: Vec<&str> = changed.iter().map(AsRef::as_ref).collect();
    let word = protocol::managed_word(changed.iter().copied());
    format!("; {word} changed: {}", changed.join(", "))
}

/// A change of the target's Workflow: what happened, what to do, and more evidence.
struct Change {
    what: String,
    then: &'static str,
    more: Vec<(&'static str, Value)>,
}

/// Compares the release and the script digests that the protocol script gives now with those the
/// target was admitted with. A file that is not the Workflow's is not among them.
fn identity_change(repo: &ManagedRepository, interrupts: &Interrupts) -> Result<Option<Change>> {
    let Some(admitted) = &repo.target_protocol else {
        return Ok(None);
    };
    let root = path_text(&repo.root);
    let release = &admitted.release;
    let kept = repo.script_digests.iter().flatten();
    let kept: Vec<_> = kept
        .map(|(key, digest)| (key.clone(), string(digest)))
        .collect();
    let now = match identity_now(&repo.root, interrupts)? {
        Ok(now) => now,
        Err(error) => {
            let changed = changed_since(&repo.root, &kept)?;
            return Ok(Some(Change {
                what: match changed.is_empty() {
                    true => format!(
                        "{root}'s Workflow protocol script no longer answers ({}); this step was \
                         admitted under Workflow {release}",
                        error.message
                    ),
                    false => format!(
                        "{root}'s Workflow identity changed since this step was admitted under \
                         Workflow {release}{} ({})",
                        changed_text(&changed),
                        error.message
                    ),
                },
                then: "restore the Workflow's scripts (the Workflow Manager's update or repair), \
                       then re-run",
                more: vec![
                    ("protocol_error", error_dict(&error)),
                    (
                        "changed_scripts",
                        strings(changed.iter().map(String::as_str)),
                    ),
                ],
            }));
        }
    };
    let changed = changed_scripts(&kept, &now.digests);
    if now.release == *release && changed.is_empty() {
        return Ok(None);
    }
    Ok(Some(Change {
        what: format!(
            "{root}'s Workflow identity changed since this step was admitted: it reported release \
             {release} and now reports {}{}",
            now.release,
            changed_text(&changed)
        ),
        then: "re-run: a fresh inspect admits the installed Workflow, or refuses it",
        more: vec![
            ("admitted_protocol_release", string(release)),
            ("installed_protocol_release", string(&now.release)),
            ("changed_scripts", strings(changed)),
        ],
    }))
}

/// Refuses a step whose target no longer runs the Workflow it was admitted with. It stands between
/// the repository preflight, which may switch to a trunk with another release, and the decision.
///
/// The refusal also says what the preflight did, so that a completed close-out never looks like a
/// failed one. `preflight_events` are the names of the events that the preflight wrote.
pub fn refuse_changed_release(
    repo: &ManagedRepository,
    preflight: &Preflight,
    preflight_events: &[String],
    interrupts: &Interrupts,
) -> Result<()> {
    let admitted = &repo.workflow_version;
    let root = path_text(&repo.root);
    let installed = installed_release(&repo.root)?;
    let change = match &installed {
        Err(problem) => Change {
            what: format!(
                "the installed Workflow release of {root} cannot be established ({}: {}); this \
                 step was admitted under Workflow {admitted}",
                problem.code, problem.message
            ),
            then: "restore .workflow-manager/installation.json, then re-run, and a fresh inspect \
                   admits it again",
            more: vec![("manifest_error", problem.value())],
        },
        Ok(installed) if installed != admitted => Change {
            what: format!(
                "{root} now runs Workflow {installed}, not Workflow {admitted}, which this step was \
                 admitted under"
            ),
            then: "re-run: a fresh inspect admits the installed release, or refuses it",
            more: Vec::new(),
        },
        Ok(_) => match identity_change(repo, interrupts)? {
            Some(change) => change,
            None => return Ok(()),
        },
    };
    let (action, gate) = match preflight {
        Preflight::Gate(gate) => ("gate", Some(gate.code)),
        Preflight::Proceed(proceed) => (proceed.action, None),
    };
    let mut items = vec![
        ("admitted", string(admitted)),
        ("installed", installed.map_or(Value::None, string)),
        ("preflight_action", string(action)),
        ("preflight_gate", gate.map_or(Value::None, string)),
        (
            "preflight_events",
            strings(preflight_events.iter().map(String::as_str)),
        ),
    ];
    items.extend(change.more);

    let mut sentences = vec![format!(
        "{}. Only the decision was refused: nothing was decided or launched, and no job record was \
         written.",
        change.what
    )];
    let closed = preflight_events.iter().any(|event| event == "closed");
    let closed_out = gate.is_none() && action == "closed_out";
    if closed && closed_out {
        sentences.push("A milestone close-out completed and was recorded.".to_owned());
    } else if closed {
        let returned = match gate {
            Some(code) => format!("the {code} gate"),
            None => format!("the {action} action"),
        };
        sentences.push(format!(
            "A milestone close-out completed and was recorded; the repository preflight then \
             returned {returned}."
        ));
    }
    if let Some(code) = gate {
        sentences.push(format!(
            "The repository preflight returned the {code} gate, which was not recorded; the next \
             invocation rediscovers it."
        ));
    } else if action != "none" && !(closed_out && closed) {
        sentences.push(format!(
            "The repository preflight's {action} action completed and was recorded."
        ));
    }
    sentences.push(format!("Next: {}.", change.then));
    let kind = ErrorKind::WorkflowReleaseChangedError;
    Err(ControllerError::new(kind, sentences.join(" "))
        .with_evidence(evidence(items))
        .into())
}
