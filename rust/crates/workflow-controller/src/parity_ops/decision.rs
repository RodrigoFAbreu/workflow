//! Operations of `decision`.

use std::path::Path;

use workflow_core::pyfmt::os::read_text;
use workflow_core::pyfmt::py_path_str;

use super::{text, Args, BadRequest, Op, Outcome};
use crate::decision::{self, DecisionError, Phase};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[
    ("decision.tables", tables),
    ("decision.decide", decide),
    ("decision.decide_no_work_item", decide_no_work_item),
    ("decision.classify_selected_action", classify),
    ("decision.uniform_decline_reason", uniform),
    ("decision.apply_dispatch_rule", apply),
    ("decision.phase_to_wire", to_wire),
    ("decision.phase_from_wire", from_wire),
    ("decision.command_token", command_token),
    ("decision.recognisers", recognisers),
    ("decision.classify_command_files", classify_files),
    ("decision.command_surface", command_surface),
    ("decision.explain_gate_command", explain),
    ("decision.branch_human_gate", branch_gate),
];

/// Why an operation stops: the case is wrong, or the ported function failed.
enum Stop {
    Case(BadRequest),
    Failed(DecisionError),
}

impl From<BadRequest> for Stop {
    fn from(error: BadRequest) -> Self {
        Stop::Case(error)
    }
}

impl From<DecisionError> for Stop {
    fn from(error: DecisionError) -> Self {
        Stop::Failed(error)
    }
}

impl From<workflow_core::errors::WorkflowError> for Stop {
    fn from(error: workflow_core::errors::WorkflowError) -> Self {
        Stop::Failed(error.into())
    }
}

fn finish(result: Result<Value, Stop>) -> Result<Outcome, BadRequest> {
    match result {
        Ok(value) => Ok(Outcome::Value(value)),
        Err(Stop::Case(error)) => Err(error),
        Err(Stop::Failed(DecisionError::Refused(error))) => Ok(error.into()),
        Err(Stop::Failed(DecisionError::Raised(error))) => Ok(Outcome::Exception {
            class: error.class().to_owned(),
            message: error.message().to_owned(),
        }),
    }
}

fn string(s: &str) -> Value {
    Value::Str(s.to_owned())
}

fn optional(s: Option<&str>) -> Value {
    s.map_or(Value::None, string)
}

fn list<'a>(items: impl IntoIterator<Item = &'a str>) -> Value {
    Value::List(items.into_iter().map(string).collect())
}

fn sorted(items: &[&str]) -> Value {
    let mut items = items.to_vec();
    items.sort_unstable();
    list(items)
}

fn dict(items: Vec<(&str, Value)>) -> Value {
    Value::Dict(items.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn table(items: &[(&str, &str)]) -> Value {
    dict(items.iter().map(|(k, v)| (*k, string(v))).collect())
}

fn items(value: &Value) -> Result<&[Value], BadRequest> {
    match value {
        Value::List(items) => Ok(items),
        _ => Err(BadRequest("expected a list".to_owned())),
    }
}

fn texts(value: &Value) -> Result<Vec<&str>, BadRequest> {
    items(value)?.iter().map(text).collect()
}

fn triple_args(value: &Value) -> Result<(Phase, &Value, &str), BadRequest> {
    match items(value)? {
        [phase, version, command] => Ok((phase_in(phase)?, version, text(command)?)),
        _ => Err(BadRequest("expected phase, version and command".to_owned())),
    }
}

fn no_phase() -> Value {
    dict(vec![("no_phase", Value::Bool(true))])
}

fn phase_in(value: &Value) -> Result<Phase, BadRequest> {
    if *value == no_phase() {
        return Ok(Phase::NoPhase);
    }
    Ok(Phase::named(text(value)?))
}

fn phase_out(phase: &Phase) -> Value {
    match phase {
        Phase::NoPhase => no_phase(),
        Phase::Named(name) => string(name),
    }
}

fn gate_value(gate: &decision::HumanGate) -> Value {
    dict(vec![
        ("repository", string(&gate.repository)),
        ("work_item_id", gate.work_item_id.clone()),
        ("phase", string(&gate.phase)),
        ("what_is_required", string(&gate.what_is_required)),
        ("artifact_path", optional(gate.artifact_path.as_deref())),
        ("safe_resume_command", string(&gate.safe_resume_command)),
    ])
}

/// The fields in the dataclass's order.
fn decision_value(result: &decision::Decision) -> Result<Value, BadRequest> {
    if result.protocol.is_some() {
        return Err(BadRequest("a protocol decision is not written".to_owned()));
    }
    let action = result.action.as_ref().map_or(Value::None, |action| {
        dict(vec![
            ("command", string(&action.command)),
            ("task_addendum", optional(action.task_addendum.as_deref())),
        ])
    });
    Ok(dict(vec![
        ("observed_phase", phase_out(&result.observed_phase)),
        ("evidence", list(result.evidence.iter().map(String::as_str))),
        ("action", action),
        ("automatic", Value::Bool(result.automatic)),
        ("gate", result.gate.as_ref().map_or(Value::None, gate_value)),
        ("declined", Value::Bool(result.declined)),
        ("reason", string(&result.reason)),
        ("protocol", Value::None),
        ("gate_code", optional(result.gate_code.as_deref())),
    ]))
}

fn tables(_: &Args) -> Result<Outcome, BadRequest> {
    let mut triples: Vec<(String, Value)> = decision::AUTOMATIC_TRIPLES
        .iter()
        .map(|(phase, version, token)| {
            let triple = Value::List(vec![phase_out(phase), optional(*version), string(token)]);
            let key = triple.py_repr().map_err(|e| BadRequest(e.to_string()))?;
            Ok((key, triple))
        })
        .collect::<Result<_, BadRequest>>()?;
    triples.sort_by(|a, b| a.0.cmp(&b.0));
    let static_gates = decision::STATIC_GATES
        .iter()
        .map(|(phase, what, resume)| (*phase, list([*what, *resume])))
        .collect();
    Ok(Outcome::Value(dict(vec![
        ("NO_PHASE", string(&Phase::NoPhase.to_string())),
        ("NO_PHASE_WIRE", string(decision::NO_PHASE_WIRE)),
        ("KNOWN_PHASES", sorted(decision::KNOWN_PHASES)),
        ("TERMINAL_PHASES", sorted(decision::TERMINAL_PHASES)),
        ("VOCABULARY_PHASES", sorted(decision::VOCABULARY_PHASES)),
        (
            "AUTOMATIC_TRIPLES",
            Value::List(triples.into_iter().map(|(_, triple)| triple).collect()),
        ),
        ("COMMANDS_REL_DIR", string(decision::COMMANDS_REL_DIR)),
        ("SELECTED_COMMANDS", sorted(decision::SELECTED_COMMANDS)),
        (
            "DELIBERATELY_NOT_SELECTED_COMMANDS",
            table(decision::DELIBERATELY_NOT_SELECTED_COMMANDS),
        ),
        (
            "CATEGORIES",
            list([
                decision::CATEGORY_SELECTED,
                decision::CATEGORY_DELIBERATELY_NOT_SELECTED,
                decision::CATEGORY_USER_ONLY,
            ]),
        ),
        (
            "PLAN_APPROVAL_GATED_VERSIONS",
            sorted(decision::PLAN_APPROVAL_GATED_VERSIONS),
        ),
        ("STATIC_GATES", dict(static_gates)),
        ("DISPATCH", list(decision::dispatched_phases())),
        ("BRANCH_GATE_PHASE", string(decision::BRANCH_GATE_PHASE)),
        ("BRANCH_GATE_TEXTS", table(decision::BRANCH_GATE_TEXTS)),
        (
            "BRANCH_GATE_TEXTS_SQUASH",
            table(decision::BRANCH_GATE_TEXTS_SQUASH),
        ),
    ])))
}

fn decide(args: &Args) -> Result<Outcome, BadRequest> {
    let run = || -> Result<Value, Stop> {
        let root = py_path_str(text(args.required(0, "root")?)?);
        let mut out = Vec::new();
        for item in items(args.required(1, "items")?)? {
            let get = |key| item.get(key).unwrap_or(&Value::None);
            let item = decision::WorkItem {
                work_item_id: get("work_item_id"),
                phase: get("phase"),
                governing_workflow_version: get("governing_workflow_version"),
                plan_approval: get("plan_approval"),
            };
            out.push(decision_value(&decision::decide(&root, &item)?)?);
        }
        Ok(Value::List(out))
    };
    finish(run())
}

fn decide_no_work_item(args: &Args) -> Result<Outcome, BadRequest> {
    let run = || -> Result<Value, Stop> {
        let mut out = Vec::new();
        for base in items(args.required(0, "bases")?)? {
            let base = match base {
                Value::None => None,
                other => Some(text(other)?),
            };
            out.push(decision_value(&decision::decide_no_work_item(base)?)?);
        }
        Ok(Value::List(out))
    };
    finish(run())
}

fn classify(args: &Args) -> Result<Outcome, BadRequest> {
    let run = || -> Result<Value, Stop> {
        let mut out = Vec::new();
        for call in items(args.required(0, "calls")?)? {
            let (phase, version, command) = triple_args(call)?;
            let result = decision::classify_selected_action(&phase, version, command)?;
            out.push(dict(vec![
                ("automatic", Value::Bool(result.automatic)),
                ("decline_reason", optional(result.decline_reason.as_deref())),
            ]));
        }
        Ok(Value::List(out))
    };
    finish(run())
}

fn uniform(args: &Args) -> Result<Outcome, BadRequest> {
    let run = || -> Result<Value, Stop> {
        let mut out = Vec::new();
        for call in items(args.required(0, "calls")?)? {
            let (phase, version, command) = triple_args(call)?;
            let reason = decision::uniform_decline_reason(&phase, version, command)?;
            out.push(Value::Str(reason));
        }
        Ok(Value::List(out))
    };
    finish(run())
}

fn apply(args: &Args) -> Result<Outcome, BadRequest> {
    let run = || -> Result<Value, Stop> {
        let version = args.required(1, "version")?;
        let mut out = Vec::new();
        for item in items(args.required(0, "selections")?)? {
            let get = |key| item.get(key).unwrap_or(&Value::None);
            let action = match get("command") {
                Value::None => None,
                command => Some(decision::Action {
                    command: text(command)?.to_owned(),
                    task_addendum: None,
                }),
            };
            let selected = decision::Decision {
                observed_phase: phase_in(get("phase"))?,
                evidence: vec!["seen".to_owned()],
                action,
                automatic: matches!(get("automatic"), Value::Bool(true)),
                gate: None,
                declined: false,
                reason: "selected".to_owned(),
                protocol: None,
                gate_code: Some("kept".to_owned()),
            };
            out.push(decision_value(&decision::apply_dispatch_rule(
                selected, version,
            )?)?);
        }
        Ok(Value::List(out))
    };
    finish(run())
}

fn to_wire(args: &Args) -> Result<Outcome, BadRequest> {
    let mut out = Vec::new();
    for phase in items(args.required(0, "phases")?)? {
        out.push(string(decision::phase_to_wire(&phase_in(phase)?)));
    }
    Ok(Outcome::Value(Value::List(out)))
}

fn from_wire(args: &Args) -> Result<Outcome, BadRequest> {
    let run = || -> Result<Value, Stop> {
        let mut out = Vec::new();
        for wire in items(args.required(0, "wires")?)? {
            out.push(phase_out(&decision::phase_from_wire(wire)?));
        }
        Ok(Value::List(out))
    };
    finish(run())
}

fn command_token(args: &Args) -> Result<Outcome, BadRequest> {
    let run = || -> Result<Value, Stop> {
        let mut out = Vec::new();
        for command in texts(args.required(0, "commands")?)? {
            out.push(string(decision::command_token(command)?));
        }
        Ok(Value::List(out))
    };
    finish(run())
}

fn recognisers(args: &Args) -> Result<Outcome, BadRequest> {
    let out = texts(args.required(0, "texts")?)?
        .into_iter()
        .map(|content| {
            Value::List(vec![
                Value::Bool(decision::carries_user_confirmation_guard(content)),
                Value::Bool(decision::carries_disable_model_invocation_flag(content)),
            ])
        })
        .collect();
    Ok(Outcome::Value(Value::List(out)))
}

fn classification(path: &str) -> Result<Value, Stop> {
    let result = decision::classify_command_files(Path::new(path))?;
    Ok(Value::Dict(
        result
            .into_iter()
            .map(|(stem, category)| (stem, string(category)))
            .collect(),
    ))
}

fn classify_files(args: &Args) -> Result<Outcome, BadRequest> {
    let path = text(args.required(0, "path")?)?;
    finish(classification(path))
}

fn command_surface(args: &Args) -> Result<Outcome, BadRequest> {
    let path = text(args.required(0, "path")?)?;
    let run = || -> Result<Value, Stop> {
        let classes = classification(path)?;
        let user_only = decision::derive_user_only_commands(Path::new(path))?;
        let mut guard = Vec::new();
        let mut flag = Vec::new();
        let Value::Dict(entries) = &classes else {
            return Err(BadRequest("not a classification".to_owned()).into());
        };
        for (stem, _) in entries {
            let file = Path::new(path).join(format!("{stem}.md"));
            let content = read_text(&file)
                .map_err(|_| BadRequest(format!("cannot read {}", file.display())))?;
            if decision::carries_user_confirmation_guard(&content) {
                guard.push(string(stem));
            }
            if decision::carries_disable_model_invocation_flag(&content) {
                flag.push(string(stem));
            }
        }
        Ok(dict(vec![
            ("classification", classes.clone()),
            ("user_only", list(user_only.iter().map(String::as_str))),
            ("guard", Value::List(guard)),
            ("flag", Value::List(flag)),
        ]))
    };
    finish(run())
}

fn explain(args: &Args) -> Result<Outcome, BadRequest> {
    let run = || -> Result<Value, Stop> {
        let root = py_path_str(text(args.required(0, "root")?)?);
        let mut out = Vec::new();
        for wid in items(args.required(1, "work_item_ids")?)? {
            out.push(Value::Str(decision::explain_gate_command(&root, wid)?));
        }
        Ok(Value::List(out))
    };
    finish(run())
}

fn branch_gate(args: &Args) -> Result<Outcome, BadRequest> {
    let run = || -> Result<Value, Stop> {
        let repository = text(args.required(0, "repository")?)?;
        let phase = args
            .optional(2, "phase")
            .map(text)
            .transpose()?
            .unwrap_or(decision::BRANCH_GATE_PHASE);
        let mut out = Vec::new();
        for gate in items(args.required(1, "gates")?)? {
            let get = |key| gate.get(key).unwrap_or(&Value::None);
            let exits: Vec<String> = texts(get("exits"))?
                .into_iter()
                .map(str::to_owned)
                .collect();
            let work_item_id = match get("work_item_id") {
                Value::None => None,
                other => Some(text(other)?),
            };
            let result = decision::branch_human_gate(
                repository,
                &decision::BranchGate {
                    code: text(get("code"))?,
                    work_item_id,
                    message: text(get("message"))?,
                    exits: &exits,
                    merge_method: gate
                        .get("merge_method")
                        .map(text)
                        .transpose()?
                        .unwrap_or("merge"),
                },
                phase,
            )?;
            out.push(gate_value(&result));
        }
        Ok(Value::List(out))
    };
    finish(run())
}
