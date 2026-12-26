//! The operation of `protocol_decision`: `pdecision.call`, whose first argument names the
//! function. `rust/parity/components/controller/adapters/repo_wrappers.py` is the Python side.

use std::path::Path;

use super::client::Shown;
use super::contract::{dict, entries, interrupts, list, option, text_option};
use super::gitops::seconds;
use super::managed::{outcome, raised};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::decision::{Decision, Phase, ProtocolInfo};
use crate::functional_review::sandbox_limits_note;
use crate::protocol::{self, Digests};
use crate::protocol_decision::{self as subject, Currency, Item, Repo};
use crate::target_state;
use crate::value::Value;
use crate::workflow_contract::QueryError;

pub(super) const OPS: &[(&str, Op)] = &[("pdecision.call", call)];

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<String>) -> Value {
    value.map_or(Value::None, Value::Str)
}

fn strings(values: impl IntoIterator<Item = String>) -> Value {
    Value::List(values.into_iter().map(Value::Str).collect())
}

fn pairs(values: Vec<(String, String)>) -> Value {
    Value::Dict(
        values
            .into_iter()
            .map(|(k, v)| (k, Value::Str(v)))
            .collect(),
    )
}

fn protocol_info(info: ProtocolInfo) -> Value {
    dict(vec![
        ("document", info.document),
        ("row", string(info.row)),
        ("disposition", string(info.disposition)),
        ("action_id", optional(info.action_id)),
        ("arguments", pairs(info.arguments)),
        ("state_identity", optional(info.state_identity)),
        ("phase", optional(info.phase)),
        ("route", optional(info.route)),
        ("alternatives", strings(info.alternatives)),
        ("release", optional(info.release)),
        ("protocol_version", optional(info.protocol_version)),
        (
            "script_digests",
            info.script_digests.map_or(Value::None, pairs),
        ),
    ])
}

pub(super) fn decision(found: Decision) -> Value {
    let phase = match found.observed_phase {
        Phase::NoPhase => dict(vec![("no_phase", Value::Bool(true))]),
        Phase::Named(name) => string(name),
    };
    let action = found.action.map_or(Value::None, |action| {
        dict(vec![
            ("command", string(action.command)),
            ("task_addendum", optional(action.task_addendum)),
        ])
    });
    let gate = found.gate.map_or(Value::None, |gate| {
        dict(vec![
            ("repository", string(gate.repository)),
            ("work_item_id", gate.work_item_id),
            ("phase", string(gate.phase)),
            ("what_is_required", string(gate.what_is_required)),
            ("artifact_path", optional(gate.artifact_path)),
            ("safe_resume_command", string(gate.safe_resume_command)),
        ])
    });
    dict(vec![
        ("observed_phase", phase),
        ("evidence", strings(found.evidence)),
        ("action", action),
        ("automatic", Value::Bool(found.automatic)),
        ("gate", gate),
        ("declined", Value::Bool(found.declined)),
        ("reason", string(found.reason)),
        (
            "protocol",
            found.protocol.map_or(Value::None, protocol_info),
        ),
        ("gate_code", optional(found.gate_code)),
    ])
}

fn currency(found: Currency) -> Value {
    let evidence = found.evidence();
    dict(vec![
        ("current", Value::Bool(found.current)),
        ("reason", optional(found.reason.map(str::to_owned))),
        ("answer", found.answer.map_or(Value::None, Shown::shown)),
        ("evidence", evidence),
    ])
}

/// The repository that a case states: `{"root", "release", "version", "digests"}`.
pub(super) struct Stated {
    root: String,
    release: Option<String>,
    version: Option<String>,
    digests: Option<Digests>,
}

impl Stated {
    pub(super) fn of(value: &Value) -> Result<Self, BadRequest> {
        let word = |key: &str| match value.get(key) {
            None | Some(Value::None) => Ok(None),
            Some(found) => text(found).map(|found| Some(found.to_owned())),
        };
        let digests = match value.get("digests") {
            None | Some(Value::None) => None,
            Some(found) => Some(entries(found)?.into_iter().collect()),
        };
        Ok(Stated {
            root: word("root")?.ok_or_else(|| BadRequest("no root".to_owned()))?,
            release: word("release")?,
            version: word("version")?,
            digests,
        })
    }

    pub(super) fn repo(&self) -> Repo<'_> {
        Repo {
            root: Path::new(&self.root),
            release: self.release.as_deref(),
            protocol_version: self.version.as_deref(),
            script_digests: self.digests.as_ref(),
        }
    }
}

/// A work item that a case states, or reads from the repository's state: `null` for none,
/// `{"read": ID}` or `{"work_item_id", "phase", "checkpoints"}`.
pub(super) struct Held {
    id: String,
    phase: String,
    checkpoints: Value,
}

impl Held {
    pub(super) fn of(
        value: &Value,
        root: &str,
    ) -> Result<Result<Option<Self>, QueryError>, BadRequest> {
        if matches!(value, Value::None) {
            return Ok(Ok(None));
        }
        if let Some(id) = value.get("read") {
            let id = text(id)?;
            let snapshot = match target_state::read(Path::new(root)).map_err(raised) {
                Ok(snapshot) => snapshot,
                Err(error) => return Ok(Err(error)),
            };
            let item = target_state::select_work_item(&snapshot, Some(id));
            return Ok(item.map_err(QueryError::Refused).map(|item| {
                item.map(|view| Held {
                    id: view.work_item_id.clone(),
                    phase: view.phase.clone(),
                    checkpoints: view.checkpoints.clone(),
                })
            }));
        }
        let word = |key: &str| match value.get(key) {
            Some(found) => text(found).map(str::to_owned),
            None => Err(BadRequest(format!("no {key}"))),
        };
        Ok(Ok(Some(Held {
            id: word("work_item_id")?,
            phase: word("phase")?,
            checkpoints: value.get("checkpoints").cloned().unwrap_or(Value::None),
        })))
    }

    pub(super) fn item(&self) -> Item<'_> {
        Item {
            work_item_id: &self.id,
            phase: &self.phase,
            checkpoints: &self.checkpoints,
        }
    }
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    let word = |index: usize| match args.optional(index, "") {
        None | Some(Value::None) => Ok(None),
        Some(value) => text(value).map(Some),
    };
    let needed = |index: usize| word(index)?.ok_or_else(|| BadRequest("an argument".to_owned()));
    let result = match name {
        "constants" => return Ok(Outcome::Value(constants())),
        "sandbox_limits_note" => return Ok(Outcome::Value(string(sandbox_limits_note()))),
        "unknown_action_ids" => {
            let listed = match args.optional(1, "listed") {
                None | Some(Value::None) => None,
                Some(Value::List(items)) => Some(items.as_slice()),
                Some(_) => return Err(BadRequest("listed must be a list".to_owned())),
            };
            subject::unknown_action_ids(listed).map(strings)
        }
        "bare_invocation" => subject::bare_invocation(needed(1)?, word(2)?).map(string),
        "rendered_command" => {
            let base = text_option(args, "base")?;
            subject::rendered_command(needed(1)?, word(2)?, base).map(string)
        }
        _ => return with_repo(name, args),
    };
    Ok(outcome(result))
}

fn with_repo(name: &str, args: &Args) -> Result<Outcome, BadRequest> {
    let stated = Stated::of(args.required(1, "repo")?)?;
    let repo = stated.repo();
    let held = match Held::of(args.required(2, "item")?, &stated.root)? {
        Ok(held) => held,
        Err(error) => return Ok(outcome(Err(error))),
    };
    let item = held.as_ref().map(Held::item);
    let interrupts = interrupts(args)?;
    let base = text_option(args, "base")?;
    let timeout = option(args, "timeout").map(seconds).transpose()?;
    let advisories = option(args, "advisories")
        .map(list)
        .transpose()?
        .unwrap_or_default();
    let answered = |index: usize| args.required(index, "answer");
    let parsed = |value: &Value| protocol::parse_decision(value);
    let with_advisories =
        |first: Value, lines: Vec<String>| Value::List(vec![first, strings(lines)]);
    let result = match name {
        "decide" => {
            subject::decide(&repo, item, base, timeout, &advisories, &interrupts).map(decision)
        }
        "preflight" => subject::preflight(&repo, item, timeout, &interrupts)
            .map(|(gate, lines)| with_advisories(gate.map_or(Value::None, decision), lines)),
        "health_gate" => subject::health_gate(&repo, item, timeout, &interrupts)
            .map(|gate| gate.map_or(Value::None, decision)),
        "decide_after_preflight" => subject::decide_after_preflight(&repo, item, base, &interrupts)
            .map(|(found, lines)| with_advisories(decision(found), lines)),
        "from_answer" => parsed(answered(3)?).and_then(|answer| {
            subject::from_answer(&repo, item, &answer, base, &advisories).map(decision)
        }),
        "check_currency" | "gate_for" => {
            let words = match name {
                "gate_for" => Some((
                    text(args.required(4, "code")?)?,
                    text(args.required(5, "text")?)?,
                )),
                _ => None,
            };
            let stored = args.required(3, "decision")?;
            let made = match stored.get("answer") {
                // A decision that no protocol answer made.
                None => Ok(Decision {
                    observed_phase: Phase::NoPhase,
                    evidence: Vec::new(),
                    action: None,
                    automatic: false,
                    gate: None,
                    declined: false,
                    reason: String::new(),
                    protocol: None,
                    gate_code: None,
                }),
                Some(answer) => parsed(answer)
                    .and_then(|answer| subject::from_answer(&repo, item, &answer, base, &[])),
            };
            made.and_then(|mut made| {
                // What the stored document holds, where a case replaces it.
                if let (Some(info), Some(document)) =
                    (&mut made.protocol, stored.get("stored_document"))
                {
                    info.document = document.clone();
                }
                match words {
                    Some((code, text)) => {
                        subject::gate_for(&repo, item, &made, code, text, &advisories).map(decision)
                    }
                    None => {
                        subject::check_currency(&repo, &made, timeout, &interrupts).map(currency)
                    }
                }
            })
        }
        name => return Err(BadRequest(format!("no function {name}"))),
    };
    Ok(outcome(result))
}

fn constants() -> Value {
    let names = |names: &[&str]| strings(names.iter().map(|name| (*name).to_owned()));
    let actions = subject::PROTOCOL_ACTIONS.iter().map(|(id, entry)| {
        let entry = dict(vec![
            ("command", string(entry.command)),
            ("route", string(entry.route)),
            ("leading", names(entry.leading)),
            ("disposition", string(entry.disposition)),
        ]);
        ((*id).to_owned(), entry)
    });
    let required = subject::REQUIRED_WORKER_ROLES.iter();
    dict(vec![
        ("DISPOSITIONS", names(&subject::DISPOSITIONS)),
        (
            "AUTOMATIC_WORKER_ROLES",
            names(&subject::AUTOMATIC_WORKER_ROLES),
        ),
        (
            "VALIDATOR_WORKER_ROLE",
            string(subject::VALIDATOR_WORKER_ROLE),
        ),
        (
            "COMMITTED_STATE_PHASES",
            names(subject::COMMITTED_STATE_PHASES),
        ),
        ("UNKNOWN_DISPOSITION", string(subject::UNKNOWN_DISPOSITION)),
        ("UNKNOWN_ACTION", string(subject::UNKNOWN_ACTION)),
        ("UNKNOWN_WORKER_ROLE", string(subject::UNKNOWN_WORKER_ROLE)),
        ("USER_ONLY_ACTION", string(subject::USER_ONLY_ACTION)),
        ("INVOCATION_MISMATCH", string(subject::INVOCATION_MISMATCH)),
        ("UNCOMMITTED_STATE", string(subject::UNCOMMITTED_STATE)),
        ("WORKFLOW_UNHEALTHY", string(subject::WORKFLOW_UNHEALTHY)),
        ("PROTOCOL_ACTIONS", Value::Dict(actions.collect())),
        (
            "REQUIRED_WORKER_ROLES",
            Value::Dict(
                required
                    .map(|(id, role)| ((*id).to_owned(), string(*role)))
                    .collect(),
            ),
        ),
        ("PLAN_START", string(subject::PLAN_START)),
        (
            "UNLAUNCHED_AUTOMATIC_ACTION_IDS",
            names(&subject::UNLAUNCHED_AUTOMATIC_ACTION_IDS),
        ),
        ("DECISION_UNSTABLE", string(subject::DECISION_UNSTABLE)),
        (
            "NO_PROGRESS_REPEATED",
            string(subject::NO_PROGRESS_REPEATED),
        ),
        (
            "REVIEW_ROUND_CAP_REACHED",
            string(subject::REVIEW_ROUND_CAP_REACHED),
        ),
        (
            "MAX_DECISIONS_PER_STEP",
            Value::int(subject::MAX_DECISIONS_PER_STEP.into()),
        ),
        (
            "DECISION_STALE_AT_LAUNCH",
            string(subject::DECISION_STALE_AT_LAUNCH),
        ),
    ])
}
