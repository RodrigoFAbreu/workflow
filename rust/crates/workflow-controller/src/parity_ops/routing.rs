//! Translate routing configuration calls for parity tests.

use std::cell::RefCell;

use super::{text, Args, BadRequest, Op, Outcome};
use crate::route_select::{self, Admission};
use crate::{routing, value::Value};

pub(super) const OPS: &[(&str, Op)] = &[
    ("routing.role_for", role_for),
    ("routing.check_value", check_value),
    ("routing.check_harness", check_harness),
    ("routing.check_role", check_role),
    ("routing.parse_role_assignment", parse_role_assignment),
    ("routing.check_role_harness", check_role_harness),
    ("routing.parse_role_harness", parse_role_harness),
    ("routing.validate_routing_mapping", validate),
    ("routing.parse_routing_config", parse),
    ("routing.load_routing_config", load),
    ("routing.worker_disallowed_tools", tools),
    ("routing.tables", tables),
    ("routing.usage_provider", usage_provider),
    ("routing.model_discovery", model_discovery),
    ("routing.check_route_values", check_route_values),
    ("routing.resolve_route", resolve_route),
    ("routing.select", select),
    ("routing.options", options),
];
fn string(s: &str) -> Value {
    Value::Str(s.into())
}
fn list(items: &[&str]) -> Value {
    Value::List(items.iter().map(|s| string(s)).collect())
}
fn boolean(v: &Value) -> Result<bool, BadRequest> {
    match v {
        Value::Bool(b) => Ok(*b),
        _ => Err(BadRequest("expected a bool".into())),
    }
}
fn result(result: Result<&str, String>) -> Outcome {
    match result {
        Ok(s) => Outcome::Value(string(s)),
        Err(message) => Outcome::Exception {
            class: "ValueError".into(),
            message,
        },
    }
}
fn pair(result: Result<(String, String), String>) -> Outcome {
    match result {
        Ok((a, b)) => Outcome::Value(Value::List(vec![Value::Str(a), Value::Str(b)])),
        Err(message) => Outcome::Exception {
            class: "ValueError".into(),
            message,
        },
    }
}
fn role_for(a: &Args) -> Result<Outcome, BadRequest> {
    Ok(
        match routing::role_for(
            a.required(0, "phase")?,
            text(a.required(1, "command")?)?,
            a.required(2, "registry_complete")?,
        ) {
            Ok(s) => Outcome::Value(string(s)),
            Err(e) => Outcome::Exception {
                class: e.class().into(),
                message: e.message().into(),
            },
        },
    )
}
fn check_value(a: &Args) -> Result<Outcome, BadRequest> {
    Ok(result(routing::check_value(a.required(0, "value")?)))
}
fn check_harness(a: &Args) -> Result<Outcome, BadRequest> {
    Ok(result(routing::check_harness(a.required(0, "value")?)))
}
fn check_role(a: &Args) -> Result<Outcome, BadRequest> {
    Ok(result(routing::check_role(a.required(0, "role")?)))
}
fn parse_role_assignment(a: &Args) -> Result<Outcome, BadRequest> {
    Ok(pair(routing::parse_role_assignment(text(
        a.required(0, "text")?,
    )?)))
}
fn check_role_harness(a: &Args) -> Result<Outcome, BadRequest> {
    let role = text(a.required(0, "role")?)?;
    let name = text(a.required(1, "name")?)?;
    if routing::check_harness(&Value::Str(name.into())).is_ok()
        && routing::adapter_role(role).is_none()
    {
        return Ok(Outcome::Exception {
            class: "KeyError".into(),
            message: workflow_core::pyfmt::py_repr_str(role),
        });
    }
    Ok(result(routing::check_role_harness(
        text(a.required(0, "role")?)?,
        text(a.required(1, "name")?)?,
    )))
}
fn parse_role_harness(a: &Args) -> Result<Outcome, BadRequest> {
    Ok(pair(routing::parse_role_harness(text(
        a.required(0, "text")?,
    )?)))
}
fn validate(a: &Args) -> Result<Outcome, BadRequest> {
    let data = a.required(0, "data")?;
    let path = text(a.required(1, "path")?)?;
    let where_ = a.optional(2, "where").map(text).transpose()?.unwrap_or("");
    let required = a
        .optional(3, "require_schema_version")
        .map(boolean)
        .transpose()?
        .unwrap_or(true);
    let unknown = a
        .optional(4, "unknown")
        .map(text)
        .transpose()?
        .unwrap_or("refuse");
    if unknown != "refuse" && unknown != "ignore" {
        return Ok(Outcome::Exception {
            class: "ValueError".into(),
            message: format!(
                "unknown must be 'refuse' or 'ignore', got {}",
                workflow_core::pyfmt::py_repr_str(unknown)
            ),
        });
    }
    let unknown = if unknown == "refuse" {
        routing::UnknownKeys::Refuse
    } else {
        routing::UnknownKeys::Ignore
    };
    Ok(
        match routing::validate_routing_mapping(data, path, where_, required, unknown) {
            Ok((config, ignored)) => Outcome::Value(Value::List(vec![
                config.to_value(),
                Value::List(ignored.into_iter().map(Value::Str).collect()),
            ])),
            Err(e) => e.into(),
        },
    )
}
fn parse(a: &Args) -> Result<Outcome, BadRequest> {
    Ok(
        match routing::parse_routing_config(
            text(a.required(0, "text")?)?,
            text(a.required(1, "path")?)?,
        ) {
            Ok(c) => Outcome::Value(c.to_value()),
            Err(e) => e.into(),
        },
    )
}
fn load(a: &Args) -> Result<Outcome, BadRequest> {
    Ok(
        match routing::load_routing_config(text(a.required(0, "path")?)?) {
            Ok(c) => Outcome::Value(c.to_value()),
            Err(e) => e.into(),
        },
    )
}
fn tools(a: &Args) -> Result<Outcome, BadRequest> {
    let single = boolean(a.required(0, "single_agent")?)?;
    let branch = boolean(a.required(1, "branch_bound")?)?;
    let mut route =
        routing::resolve_route(routing::MILESTONE_PLAN, &routing::RouteOverrides::default())
            .map_err(BadRequest)?;
    route.single_agent = single;
    Ok(Outcome::Value(list(&routing::worker_disallowed_tools(
        &route, branch,
    ))))
}
fn tables(_: &Args) -> Result<Outcome, BadRequest> {
    let routes = Value::Dict(
        routing::ROLE_ROUTES
            .iter()
            .map(|(name, route)| {
                (
                    (*name).into(),
                    Value::Dict(vec![
                        ("model".into(), route.model.map_or(Value::None, string)),
                        ("effort".into(), route.effort.map_or(Value::None, string)),
                        ("single_agent".into(), Value::Bool(route.single_agent)),
                    ]),
                )
            })
            .collect(),
    );
    let stems = Value::Dict(
        routing::ROLE_BY_COMMAND_STEM
            .iter()
            .map(|(k, v)| ((*k).into(), string(v)))
            .collect(),
    );
    let adapter = Value::Dict(
        routing::ROLES
            .iter()
            .map(|r| {
                (
                    (*r).into(),
                    string(routing::adapter_role(r).expect("registered role")),
                )
            })
            .collect(),
    );
    let mut roles = routing::ROLES.to_vec();
    roles.sort_unstable();
    Ok(Outcome::Value(Value::Dict(vec![
        ("ROLE_ROUTES".into(), routes),
        ("ROLES".into(), list(&roles)),
        ("SUBAGENT_TOOLS".into(), list(routing::SUBAGENT_TOOLS)),
        (
            "BRANCH_GUARD_TOOLS".into(),
            list(routing::BRANCH_GUARD_TOOLS),
        ),
        (
            "ASYNC_UNOWNABLE_TOOLS".into(),
            list(routing::ASYNC_UNOWNABLE_TOOLS),
        ),
        ("ROLE_BY_COMMAND_STEM".into(), stems),
        ("FIELDS".into(), list(routing::FIELDS)),
        ("FALLBACK_KEY".into(), string(routing::FALLBACK_KEY)),
        (
            "FALLBACK_ENTRY_KEYS".into(),
            list(routing::FALLBACK_ENTRY_KEYS),
        ),
        (
            "LOCAL_REVIEW_ROLES".into(),
            list(routing::LOCAL_REVIEW_ROLES),
        ),
        ("LOCAL_APPLY_ROLES".into(), list(routing::LOCAL_APPLY_ROLES)),
        ("IMPLEMENT_ROLES".into(), list(routing::IMPLEMENT_ROLES)),
        ("ADAPTER_ROLE".into(), adapter),
        ("CONFIG_SCHEMA_VERSION".into(), Value::int(1)),
        ("UNKNOWN_REFUSE".into(), string(routing::UNKNOWN_REFUSE)),
        ("UNKNOWN_IGNORE".into(), string(routing::UNKNOWN_IGNORE)),
        ("SECTION_KEYS".into(), list(routing::SECTION_KEYS)),
        ("DEFAULT_MODEL".into(), string(routing::DEFAULT_MODEL)),
        ("DEFAULT_EFFORT".into(), string(routing::DEFAULT_EFFORT)),
    ])))
}

fn usage_provider(a: &Args) -> Result<Outcome, BadRequest> {
    Ok(
        match crate::route_select::usage_provider(text(a.required(0, "harness_name")?)?) {
            Ok(provider) => Outcome::Value(string(provider)),
            Err(error) => error.into(),
        },
    )
}

fn model_discovery(a: &Args) -> Result<Outcome, BadRequest> {
    let models = match a.optional(0, "models") {
        None => Vec::new(),
        Some(Value::List(values)) => values
            .iter()
            .map(|v| text(v).map(str::to_owned))
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(BadRequest("expected models list".into())),
    };
    let source = a
        .optional(1, "source")
        .map(text)
        .transpose()?
        .unwrap_or(routing::SOURCE_NOT_LOOKED_UP);
    let optional = |v: Option<&Value>| -> Result<Option<String>, BadRequest> {
        match v {
            None | Some(Value::None) => Ok(None),
            Some(value) => Ok(Some(text(value)?.into())),
        }
    };
    let fetched_at = optional(a.optional(2, "fetched_at"))?;
    let reason = optional(a.optional(3, "reason"))?;
    Ok(
        match routing::ModelDiscovery::new(models, source, fetched_at, reason) {
            Ok(value) => Outcome::Value(Value::Dict(vec![
                (
                    "models".into(),
                    Value::List(value.models.into_iter().map(Value::Str).collect()),
                ),
                ("source".into(), string(&value.source)),
                (
                    "fetched_at".into(),
                    value.fetched_at.map_or(Value::None, Value::Str),
                ),
                (
                    "reason".into(),
                    value.reason.map_or(Value::None, Value::Str),
                ),
            ])),
            Err(message) => Outcome::Exception {
                class: "ValueError".into(),
                message,
            },
        },
    )
}

fn check_route_values(a: &Args) -> Result<Outcome, BadRequest> {
    let role = text(a.required(0, "role")?)?;
    let harness = text(a.required(1, "harness_name")?)?;
    fn optional(value: &Value) -> Result<Option<&str>, BadRequest> {
        match value {
            Value::None => Ok(None),
            Value::Str(s) => Ok(Some(s)),
            _ => Err(BadRequest("expected optional string".into())),
        }
    }
    let model = optional(a.required(2, "model")?)?;
    let effort = optional(a.required(3, "effort")?)?;
    let extra = match a.required(4, "extra_models")? {
        Value::Dict(items) => items
            .iter()
            .map(|(name, values)| match values {
                Value::List(items) => Ok((
                    name.clone(),
                    items
                        .iter()
                        .map(|v| text(v).map(str::to_owned))
                        .collect::<Result<Vec<_>, _>>()?,
                )),
                _ => Err(BadRequest("expected model list".into())),
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(BadRequest("expected model mapping".into())),
    };
    if let Err(error) = crate::harness::get(harness) {
        return Ok(error.into());
    }
    Ok(
        match routing::check_route_values(role, harness, model, effort, &extra) {
            Ok(()) => Outcome::Value(Value::None),
            Err(message) => Outcome::Exception {
                class: "ValueError".into(),
                message,
            },
        },
    )
}

fn resolve_route(a: &Args) -> Result<Outcome, BadRequest> {
    fn optional_text(value: Option<&Value>) -> Result<Option<String>, BadRequest> {
        match value {
            None | Some(Value::None) => Ok(None),
            Some(value) => Ok(Some(text(value)?.into())),
        }
    }
    fn assignments(value: Option<&Value>) -> Result<Vec<(String, String)>, BadRequest> {
        match value {
            None | Some(Value::None) => Ok(Vec::new()),
            Some(Value::Dict(items)) => items
                .iter()
                .map(|(key, value)| Ok((key.clone(), text(value)?.into())))
                .collect(),
            _ => Err(BadRequest("expected assignments".into())),
        }
    }
    let role = text(a.required(0, "role")?)?;
    let config = match a.optional(6, "config") {
        None | Some(Value::None) => None,
        Some(value) => match routing::validate_routing_mapping(
            value,
            "routing.json",
            "",
            false,
            routing::UnknownKeys::Refuse,
        ) {
            Ok((config, _)) => Some(config),
            Err(error) => return Ok(error.into()),
        },
    };
    let options = routing::RouteOverrides {
        cli_model: optional_text(a.optional(1, "cli_model"))?,
        cli_effort: optional_text(a.optional(2, "cli_effort"))?,
        cli_role_models: assignments(a.optional(3, "cli_role_models"))?,
        cli_role_efforts: assignments(a.optional(4, "cli_role_efforts"))?,
        cli_role_harnesses: assignments(a.optional(5, "cli_role_harnesses"))?,
        config,
    };
    Ok(match routing::resolve_route(role, &options) {
        Ok(route) => Outcome::Value(Value::Dict(vec![
            ("record".into(), route.to_record()),
            ("disallowed_tools".into(), list(route.disallowed_tools())),
        ])),
        Err(message) => Outcome::Exception {
            class: "ValueError".into(),
            message,
        },
    })
}

#[derive(Clone)]
struct ScriptHold(Value);

impl crate::route_select::Hold for ScriptHold {
    fn waitable(&self) -> bool {
        matches!(self.0.get("waitable"), Some(Value::Bool(true)))
    }
    fn resume_at(&self) -> Option<f64> {
        match self.0.get("resume_at") {
            Some(Value::Float(n)) => Some(*n),
            Some(Value::Int(n)) => n.parse().ok(),
            _ => None,
        }
    }
}

fn select(a: &Args) -> Result<Outcome, BadRequest> {
    let Value::List(chain) = a.required(0, "chain")? else {
        return Err(BadRequest("expected chain".into()));
    };
    let unavailable = a.required(1, "unavailable")?;
    let answers = a.required(2, "answers")?;
    let mut routes = Vec::new();
    for value in chain {
        let harness = text(value)?;
        routes.push(routing::ResolvedRoute {
            role: "review-plan".into(),
            model: None,
            effort: None,
            single_agent: true,
            model_source: "inherit".into(),
            effort_source: "inherit".into(),
            harness: harness.into(),
            harness_source: "default".into(),
        });
    }
    let calls = RefCell::new(Vec::new());
    let selected = route_select::select(
        &routes,
        |route| {
            calls.borrow_mut().push(Value::List(vec![
                string("unavailable"),
                string(&route.harness),
            ]));
            unavailable
                .get(&route.harness)
                .and_then(|v| text(v).ok())
                .map(str::to_owned)
        },
        |route, provider| {
            calls.borrow_mut().push(Value::List(vec![
                string("admit"),
                string(&route.harness),
                string(provider),
            ]));
            match answers.get(provider) {
                Some(Value::Dict(items)) => Admission::Hold(ScriptHold(Value::Dict(items.clone()))),
                Some(Value::Str(token)) => Admission::Token(Some(token.clone())),
                _ => Admission::Token(None),
            }
        },
    );
    let selection = match selected {
        Ok(value) => value,
        Err(error) => return Ok(error.into()),
    };
    let skipped = selection
        .skipped
        .into_iter()
        .map(|(position, harness, cause)| {
            Value::List(vec![
                Value::int(position as i64),
                Value::Str(harness),
                string(cause),
            ])
        })
        .collect();
    Ok(Outcome::Value(Value::Dict(vec![
        ("outcome".into(), string(selection.outcome)),
        ("skipped".into(), Value::List(skipped)),
        (
            "position".into(),
            selection
                .position
                .map_or(Value::None, |v| Value::int(v as i64)),
        ),
        (
            "route".into(),
            selection.route.map_or(Value::None, |v| v.to_record()),
        ),
        (
            "token".into(),
            selection.token.map_or(Value::None, Value::Str),
        ),
        ("hold".into(), selection.hold.map_or(Value::None, |v| v.0)),
        (
            "error".into(),
            selection.error.map_or(Value::None, Value::Str),
        ),
        ("calls".into(), Value::List(calls.into_inner())),
    ])))
}

fn options(a: &Args) -> Result<Outcome, BadRequest> {
    let role = text(a.required(0, "role")?)?;
    let values = a.required(1, "values")?;
    fn maybe_text(value: Option<&Value>) -> Result<Option<String>, BadRequest> {
        match value {
            None | Some(Value::None) => Ok(None),
            Some(value) => Ok(Some(text(value)?.into())),
        }
    }
    fn assignments(value: Option<&Value>) -> Result<Vec<(String, String)>, BadRequest> {
        match value {
            None => Ok(Vec::new()),
            Some(Value::Dict(items)) => items
                .iter()
                .map(|(key, value)| Ok((key.clone(), text(value)?.into())))
                .collect(),
            _ => Err(BadRequest("expected mapping".into())),
        }
    }
    fn models(value: Option<&Value>) -> Result<Vec<String>, BadRequest> {
        match value {
            None => Ok(Vec::new()),
            Some(Value::List(items)) => items.iter().map(|v| text(v).map(str::to_owned)).collect(),
            _ => Err(BadRequest("expected list".into())),
        }
    }
    let config = match values.get("config") {
        None | Some(Value::None) => None,
        Some(value) => match routing::validate_routing_mapping(
            value,
            "routing.json",
            "",
            false,
            routing::UnknownKeys::Refuse,
        ) {
            Ok((config, _)) => Some(config),
            Err(error) => return Ok(error.into()),
        },
    };
    let mut discovery = Vec::new();
    if let Some(Value::Dict(items)) = values.get("discovery") {
        for (name, found) in items {
            let source = maybe_text(found.get("source"))?
                .unwrap_or_else(|| routing::SOURCE_NOT_LOOKED_UP.into());
            let entry = routing::ModelDiscovery::new(
                models(found.get("models"))?,
                &source,
                maybe_text(found.get("fetched_at"))?,
                maybe_text(found.get("reason"))?,
            );
            match entry {
                Ok(entry) => discovery.push((name.clone(), entry)),
                Err(message) => {
                    return Ok(Outcome::Exception {
                        class: "ValueError".into(),
                        message,
                    })
                }
            }
        }
    }
    let mut harness_models = Vec::new();
    if let Some(Value::Dict(items)) = values.get("harness_models") {
        for (name, value) in items {
            harness_models.push((name.clone(), models(Some(value))?));
        }
    }
    let overrides = routing::RouteOverrides {
        cli_model: maybe_text(values.get("cli_model"))?,
        cli_effort: maybe_text(values.get("cli_effort"))?,
        cli_role_models: assignments(values.get("cli_role_models"))?,
        cli_role_efforts: assignments(values.get("cli_role_efforts"))?,
        cli_role_harnesses: assignments(values.get("cli_role_harnesses"))?,
        config,
    };
    let opts = routing::RoutingOptions {
        overrides,
        config_source: maybe_text(values.get("config_source"))?,
        harness_models,
        discovery,
    };
    let opts = match routing::RoutingOptions::new(opts) {
        Ok(opts) => opts,
        Err(routing::RoutingOptionsError::Value(message)) => {
            return Ok(Outcome::Exception {
                class: "ValueError".into(),
                message,
            })
        }
        Err(routing::RoutingOptionsError::Config(error)) => return Ok(error.into()),
    };
    let route = match opts.resolve(role) {
        Ok(route) => route,
        Err(message) => {
            return Ok(Outcome::Exception {
                class: "ValueError".into(),
                message,
            })
        }
    };
    let chain = opts.chain(role).map_err(BadRequest)?;
    Ok(Outcome::Value(Value::Dict(vec![
        (
            "config_source".into(),
            opts.config_source.map_or(Value::None, Value::Str),
        ),
        ("resolve".into(), route.to_record()),
        (
            "chain".into(),
            Value::List(chain.iter().map(|v| v.to_record()).collect()),
        ),
    ])))
}
