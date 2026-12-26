//! Exercise the job gates and review choices against the Python adapter.

use std::path::Path;

use workflow_platform::process::Interrupts;

use super::contract::{dict, entries, list};
use super::managed::{outcome, refused};
use super::pdecision::{decision as shown_decision, Held, Stated};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::decision::{phase_from_wire, Action, Decision, Phase};
use crate::job::{self, Classified, SeenState};
use crate::protocol;
use crate::protocol_decision::{self, Item, Repo};
use crate::review_mode::{self, Choice, Signal, Stage};
use crate::review_rounds::{RoundCaps, DEFAULT_ROUND_CAPS};
use crate::routing::{self, ResolvedRoute, RouteOverrides, RoutingOptions, UnknownKeys};
use crate::target_state;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("job_gates.call", call)];

fn s(word: impl Into<String>) -> Value {
    Value::Str(word.into())
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn word<'a>(value: &'a Value, key: &str) -> Result<Option<&'a str>, BadRequest> {
    match field(value, key) {
        Value::None => Ok(None),
        found => text(found).map(Some),
    }
}

fn flag(value: &Value) -> Result<bool, BadRequest> {
    match value {
        Value::Bool(flag) => Ok(*flag),
        _ => Err(BadRequest("expected a boolean".to_owned())),
    }
}

fn stage(value: &Value) -> Result<Stage, BadRequest> {
    Stage::from_name(text(value)?).ok_or_else(|| BadRequest("expected a review stage".to_owned()))
}

fn classified(found: &Classified) -> Value {
    let (created, decided, id) = &found.key;
    Value::List(vec![
        Value::List(vec![s(created), decided.clone(), s(id)]),
        found.class.map_or(Value::None, s),
        found.end_identity.clone(),
        found.start_identity.clone(),
        s(&found.report),
    ])
}

fn signal(found: Signal) -> Value {
    dict(vec![
        ("status", s(found.status)),
        (
            "lowered",
            Value::List(found.lowered.into_iter().map(s).collect()),
        ),
        ("label_clause", Value::Bool(found.label_clause)),
        ("other", Value::Bool(found.other)),
    ])
}

fn choice(found: Choice) -> Value {
    dict(vec![
        ("kind", s(found.kind.name())),
        ("harness", found.harness.map_or(Value::None, s)),
        ("lowered", Value::Bool(found.lowered)),
        ("reason", s(found.reason)),
        ("signal", found.signal.map_or(Value::None, signal)),
    ])
}

fn pair((stage, kind): (Stage, &str)) -> Value {
    Value::List(vec![s(stage.name()), s(kind)])
}

fn decision(spec: &Value, repo: &Repo, item: Option<Item>) -> job::Result<Decision> {
    if let Some(answer) = spec.get("answer") {
        let answer = protocol::parse_decision(answer)?;
        let mut decision = protocol_decision::from_answer(repo, item, &answer, None, &[])?;
        if let (Some(document), Some(info)) = (spec.get("stored_document"), &mut decision.protocol)
        {
            info.document = document.clone();
        }
        Ok(decision)
    } else {
        let observed_phase = match spec.get("phase") {
            Some(phase) => phase_from_wire(phase)?,
            None => Phase::NoPhase,
        };
        let action = match spec.get("command") {
            Some(Value::Str(command)) => Some(Action {
                command: command.clone(),
                task_addendum: None,
            }),
            _ => None,
        };
        Ok(Decision {
            automatic: action.is_some(),
            action,
            observed_phase,
            evidence: Vec::new(),
            gate: None,
            declined: false,
            reason: String::new(),
            protocol: None,
            gate_code: None,
        })
    }
}

fn routes(spec: &Value) -> Result<RoutingOptions, BadRequest> {
    let map = |name| {
        spec.get(name)
            .map(entries)
            .transpose()
            .map(Option::unwrap_or_default)
    };
    let config = spec
        .get("config")
        .map(|input| {
            routing::validate_routing_mapping(input, "routes", "", true, UnknownKeys::Refuse)
                .map(|(config, _)| config)
                .map_err(|error| BadRequest(error.to_string()))
        })
        .transpose()?;
    let mut role_harnesses = map("cli_role_harnesses")?;
    // The oracle's test registry also admits Codex for ordinary worker roles.
    if matches!(spec.get("all_codex"), Some(Value::Bool(true))) {
        role_harnesses = routing::ADAPTER_ROLE
            .iter()
            .filter(|(_, adapter)| *adapter != crate::harness::FUNCTIONAL_TESTER)
            .map(|(role, _)| ((*role).to_owned(), "codex".to_owned()))
            .collect();
    }
    Ok(RoutingOptions {
        overrides: RouteOverrides {
            cli_model: word(spec, "cli_model")?.map(str::to_owned),
            cli_effort: word(spec, "cli_effort")?.map(str::to_owned),
            cli_role_models: map("cli_role_models")?,
            cli_role_efforts: map("cli_role_efforts")?,
            cli_role_harnesses: role_harnesses,
            config,
        },
        ..RoutingOptions::default()
    })
}

fn caps(spec: &Value) -> Result<RoundCaps, BadRequest> {
    let cap = |key, default| match spec.get(key) {
        Some(Value::Int(n)) => n
            .parse()
            .map_err(|_| BadRequest(format!("invalid {key} cap"))),
        Some(_) => Err(BadRequest(format!("invalid {key} cap"))),
        None => Ok(default),
    };
    Ok(RoundCaps {
        local: cap("local", DEFAULT_ROUND_CAPS.local)?,
        external: cap("external", DEFAULT_ROUND_CAPS.external)?,
    })
}

fn route(spec: &Value) -> Result<ResolvedRoute, BadRequest> {
    let role = text(field(spec, "role"))?;
    let harness = text(field(spec, "harness"))?;
    Ok(ResolvedRoute {
        role: role.to_owned(),
        harness: harness.to_owned(),
        model: None,
        effort: None,
        single_agent: false,
        model_source: "inherit".to_owned(),
        effort_source: "inherit".to_owned(),
        harness_source: "default".to_owned(),
    })
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    let spec = args.required(1, "spec")?;
    let result = match name {
        "names_requirement" => Value::Bool(job::names_requirement(text(spec)?)),
        "worker_report" => s(job::worker_report(spec)),
        "protocol_job_class" => {
            let found = job::protocol_job_class(
                field(spec, "record"),
                field(spec, "target_repo"),
                field(spec, "work_item_id"),
                field(spec, "action_id"),
            )
            .map(|entry| entry.as_ref().map_or(Value::None, classified));
            return Ok(outcome(found));
        }
        "obtained" => job::obtained(spec),
        "with_disposition" => {
            job::with_disposition(field(spec, "common"), text(field(spec, "disposition"))?)
        }
        "adapter_role" => {
            let entry = route(spec)?;
            match routing::adapter_role(&entry.role) {
                Some(role) => s(role),
                None => {
                    return Ok(Outcome::Exception {
                        class: "KeyError".into(),
                        message: workflow_core::pyfmt::py_repr_str(&entry.role),
                    })
                }
            }
        }
        "launcher_error" => {
            let found = job::launcher_error(&route(spec)?)
                .map(|error| error.as_ref().map_or(Value::None, refused));
            return Ok(outcome(found));
        }
        "sticky_stop_message" => s(job::sticky_stop_message(
            text(field(spec, "mode"))?,
            stage(field(spec, "stage"))?,
        )),
        _ => return with_repo(name, spec),
    };
    Ok(Outcome::Value(result))
}

fn with_repo(name: &str, spec: &Value) -> Result<Outcome, BadRequest> {
    let stated = Stated::of(field(spec, "repo"))?;
    let repo = stated.repo();
    let runtime = Path::new(word(spec, "runtime")?.unwrap_or("runtime"));
    let interrupts = Interrupts::never();
    if name == "decide_protocol_current" {
        return Ok(outcome(current(&repo, runtime, spec, &interrupts)?));
    }
    let held = match Held::of(
        field(spec, "item"),
        &workflow_core::pyfmt::os::path_text(repo.root),
    )? {
        Ok(held) => held,
        Err(error) => return Ok(error.into()),
    };
    let item = held.as_ref().map(Held::item);
    let id = item.map(|item| item.work_item_id);
    let decision = match decision(spec, &repo, item) {
        Ok(decision) => decision,
        Err(error) => return Ok(error.into()),
    };
    let advisories = spec
        .get("advisories")
        .map(list)
        .transpose()?
        .unwrap_or_default();
    let gate = |result: job::Result<Option<Decision>>| {
        result.map(|gate| gate.map_or(Value::None, shown_decision))
    };
    let found = match name {
        "unstable_gate" => {
            let seen = match field(spec, "seen") {
                Value::List(states) => states
                    .iter()
                    .map(|state| match state {
                        Value::List(ids) => Ok(SeenState::WorkItemIds(ids.clone())),
                        other => Ok(SeenState::Identity(text(other)?.to_owned())),
                    })
                    .collect::<Result<Vec<_>, BadRequest>>()?,
                _ => return Err(BadRequest("expected a list of states".into())),
            };
            job::unstable_gate(&repo, item, &decision, &seen, &advisories).map(shown_decision)
        }
        "stored_job_records" => Ok(Value::List(job::stored_job_records(runtime))),
        "protocol_job_classes" => job::protocol_job_classes(
            &job::stored_job_records(runtime),
            &repo,
            id,
            text(field(spec, "action_id"))?,
        )
        .map(|found| Value::List(found.iter().map(classified).collect())),
        "last_refusal_report" => job::last_refusal_report(runtime, &repo, item, &decision).map(s),
        "no_progress_gate" => gate(job::no_progress_gate(
            runtime,
            &repo,
            item,
            &decision,
            &advisories,
        )),
        "review_cap_gate" => gate(job::review_cap_gate(
            runtime,
            &repo,
            item,
            &decision,
            &caps(field(spec, "caps"))?,
            &advisories,
        )),
        "external_review_cap_gate" => gate(job::external_review_cap_gate(
            &repo,
            item,
            &decision,
            &caps(field(spec, "caps"))?,
            &advisories,
        )),
        "worker_route" => job::worker_route(
            &decision,
            spec.get("registry_complete").map(flag).transpose()?,
            &routes(field(spec, "routes"))?,
        )
        .map(|route| route.to_record()),
        "external_review_stage" => {
            Ok(job::external_review_stage(&decision).map_or(Value::None, pair))
        }
        "admitted_digests" => Ok(job::admitted_digests(&repo).map_or(Value::None, |digests| {
            Value::Dict(
                digests
                    .into_iter()
                    .map(|(key, value)| (key, s(value)))
                    .collect(),
            )
        })),
        "review_mode_signal" => job::review_mode_signal(&repo, &interrupts)
            .map(|found| found.map_or(Value::None, signal)),
        "choose_review" | "review_mode_report" => {
            let routes = routes(field(spec, "routes"))?;
            let options = job::ReviewOptions {
                mode: word(spec, "mode")?.unwrap_or(review_mode::MODE_AUTO),
                source: word(spec, "source")?.unwrap_or("default"),
                reviewer: word(spec, "reviewer")?,
                routes: &routes,
            };
            if name == "choose_review" {
                job::choose_review(&repo, &decision, &options, &interrupts).map(|found| {
                    found.map_or(Value::None, |(target, chosen)| {
                        Value::List(vec![pair(target), choice(chosen)])
                    })
                })
            } else {
                job::review_mode_report(runtime, &repo, id, &decision, &options, &interrupts)
                    .map(|found| found.unwrap_or(Value::None))
            }
        }
        "sticky_review_stop" => {
            let Value::List(key) = field(spec, "signal_key") else {
                return Err(BadRequest("no signal key".into()));
            };
            let [status, lowered, label, other] = key.as_slice() else {
                return Err(BadRequest("invalid signal key".into()));
            };
            Ok(Value::Bool(job::sticky_review_stop(
                runtime,
                repo.root,
                id,
                stage(field(spec, "stage"))?,
                word(spec, "state_identity")?,
                (text(status)?, flag(lowered)?, flag(label)?, flag(other)?),
            )))
        }
        _ => return Err(BadRequest(format!("unknown function {name}"))),
    };
    Ok(outcome(found))
}

fn current(
    repo: &Repo,
    runtime: &Path,
    spec: &Value,
    interrupts: &Interrupts,
) -> Result<job::Result<Value>, BadRequest> {
    let id = word(spec, "work_item_id")?;
    let base = word(spec, "base")?;
    let caps = caps(field(spec, "caps"))?;
    Ok((|| {
        let snapshot = target_state::read(repo.root)?;
        let item = target_state::select_work_item(&snapshot, id)?;
        let pre_state = job::PreState::capture(repo.root, &snapshot, item, interrupts)?;
        let state = job::CurrentState {
            item: item.cloned(),
            pre_state,
        };
        let options = job::DecisionOptions {
            runtime_root: runtime,
            work_item_id: id,
            base,
            caps: &caps,
            interrupts,
        };
        let (decision, state) = job::decide_protocol_current(repo, state, options)?;
        Ok(Value::List(vec![
            shown_decision(decision),
            state.item.map_or(Value::None, |item| s(item.work_item_id)),
            state.pre_state.to_record(),
        ]))
    })())
}
