//! The check of the configuration that Codex composes for a launch: `config/read` with its layers.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::path_text;

use super::policy::{
    Disposition, CONFIG_SOURCES, FORBIDDEN_EFFECTIVE_KEYS, INSTRUCTION_KEYS,
    MANAGED_APPROVED_LEAVES, ORIGIN_ALLOWED, SERVICE_TIER,
};
use super::{refuse, Result, ReviewError};
use crate::value::{dict_from_pairs, Value};

const NONE: Value = Value::None;
pub(crate) const UNSET: &str = "<unset>";

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn dict(items: Vec<(&str, Value)>) -> Value {
    Value::Dict(crate::runtime::evidence(items))
}

/// The leaves of `value` under dotted keys, lists by index, as `config/read` names its origins. An empty
/// table or list is a leaf, and so is `value` itself when it is neither.
pub fn flatten(value: &Value, prefix: &str) -> Vec<(String, Value)> {
    fn walk(value: &Value, prefix: &str, out: &mut Vec<(String, Value)>) {
        let below = |key: &str| match prefix {
            "" => key.to_owned(),
            _ => format!("{prefix}.{key}"),
        };
        match value {
            Value::Dict(items) if !items.is_empty() => {
                items.iter().for_each(|(k, v)| walk(v, &below(k), out));
            }
            Value::List(items) if !items.is_empty() => {
                let items = items.iter().enumerate();
                items.for_each(|(i, v)| walk(v, &below(&i.to_string()), out));
            }
            leaf => out.push((prefix.to_owned(), leaf.clone())),
        }
    }
    let mut leaves = Vec::new();
    walk(value, prefix, &mut leaves);
    // Two paths can give one dotted key: the last one counts, as in a Python dict.
    match dict_from_pairs(leaves) {
        Value::Dict(leaves) => leaves,
        _ => Vec::new(),
    }
}

/// The value at a dotted key; `None` when it is not there.
pub fn lookup<'a>(config: &'a Value, dotted: &str) -> &'a Value {
    let mut parts = dotted.split('.');
    let found = parts.try_fold(config, |node, part| node.get(part));
    found.unwrap_or(&NONE)
}

/// The origins by name, in the order of the names.
pub(crate) fn sorted(origins: &[(String, Value)]) -> Vec<&(String, Value)> {
    let mut origins: Vec<_> = origins.iter().collect();
    origins.sort_by(|a, b| a.0.cmp(&b.0));
    origins
}

/// The origin of `key`: its own, or that of the first leaf below it. The names hold paths, so they are
/// only compared by their start.
pub fn origin<'a>(origins: &'a [(String, Value)], key: &str) -> &'a Value {
    let own = origins.iter().find(|(name, _)| name == key);
    let below = format!("{key}.");
    let found = own.or_else(|| {
        let below = origins.iter().filter(|(name, _)| name.starts_with(&below));
        below.min_by(|a, b| a.0.cmp(&b.0))
    });
    found.map_or(&NONE, |(_, origin)| origin)
}

/// What a launch is composed for.
#[derive(Clone, Copy, Debug)]
pub struct EffectivePlan<'a> {
    pub model: &'a str,
    pub effort: &'a str,
    pub tree: &'a Path,
    pub tmpdir: &'a Path,
    /// The private home, whose `config.toml` is the one user layer; `None` leaves that unchecked.
    pub codex_home: Option<&'a Path>,
}

/// Each value that the composed configuration must have, tables whole.
pub fn effective_policy(plan: &EffectivePlan) -> Vec<(&'static str, Value)> {
    let sandbox = vec![
        (
            "writable_roots",
            Value::List(vec![string(path_text(plan.tmpdir))]),
        ),
        ("network_access", Value::Bool(false)),
        ("exclude_tmpdir_env_var", Value::Bool(true)),
        ("exclude_slash_tmp", Value::Bool(true)),
    ];
    let trust = dict(vec![("trust_level", string("untrusted"))]);
    vec![
        ("model_provider", string("openai")),
        ("sandbox_mode", string("workspace-write")),
        ("approval_policy", string("never")),
        ("web_search", string("disabled")),
        ("notify", Value::List(Vec::new())),
        ("mcp_servers", dict(Vec::new())),
        ("hooks", dict(Vec::new())),
        ("project_root_markers", Value::List(vec![string(".git")])),
        ("skills.bundled.enabled", Value::Bool(false)),
        ("model", string(plan.model)),
        ("model_reasoning_effort", string(plan.effort)),
        ("service_tier", string(SERVICE_TIER)),
        ("sandbox_workspace_write", dict(sandbox)),
        ("projects", dict(vec![(&path_text(plan.tree), trust)])),
    ]
}

pub(crate) fn refused(message: String, evidence: Vec<(&str, Value)>) -> ReviewError {
    let check = ("check", string("effective"));
    refuse(message, std::iter::once(check).chain(evidence).collect())
}

/// Python cannot look a list or a table up in a set or a dict: a `TypeError`.
pub(crate) fn hashable(value: &Value, what: &str) -> Result<()> {
    if !matches!(value, Value::List(_) | Value::Dict(_)) {
        return Ok(());
    }
    let kind = value.type_name();
    let message = format!("cannot use '{kind}' as a {what} (unhashable type: '{kind}')");
    Err(WorkflowError::builtin("TypeError", message).into())
}

/// Whether `value` is this text.
fn is_text(value: &Value, text: &str) -> bool {
    matches!(value, Value::Str(own) if own == text)
}

/// Whether a managed layer may give `leaf` this value.
pub(crate) fn is_approved(leaf: &str, value: &Value) -> bool {
    let mut approved = MANAGED_APPROVED_LEAVES.iter();
    approved.any(|(name, wanted)| *name == leaf && *value == string(*wanted))
}

/// Refuses a composed configuration that is not the one of the plan: a value that differs, a layer that
/// is unknown or carries what it may not, or a key that a layer other than the packaged defaults may not
/// set.
pub fn check_effective(composed: &Value, plan: &EffectivePlan) -> Result<()> {
    let (Some(config @ Value::Dict(_)), Some(Value::Dict(origins)), Some(Value::List(layers))) = (
        composed.get("config"),
        composed.get("origins"),
        composed.get("layers"),
    ) else {
        let message = "the composed configuration is not a config/read result with layers";
        return Err(refused(message.to_owned(), vec![]));
    };
    check_layers(layers, plan.codex_home)?;
    for (key, wanted) in effective_policy(plan) {
        let got = lookup(config, key);
        let is_empty = matches!(&wanted, Value::Dict(items) if items.is_empty())
            || matches!(&wanted, Value::List(items) if items.is_empty());
        if *got != wanted && !(is_empty && matches!(got, Value::None)) {
            return Err(differs(key, &wanted, got, origins)?);
        }
    }
    check_sources(config, origins, |top| {
        FORBIDDEN_EFFECTIVE_KEYS.contains(&top)
    })
}

/// Refuses instructions that come from no known layer, a value from a layer that may give none, and a key
/// that only the packaged defaults may set: a skill, or one whose first part `is_forbidden`.
pub(crate) fn check_sources(
    config: &Value,
    origins: &[(String, Value)],
    is_forbidden: impl Fn(&str) -> bool,
) -> Result<()> {
    for key in INSTRUCTION_KEYS {
        let value = lookup(config, key);
        if value.truthy() && matches!(origin(origins, key), Value::None) {
            let message = format!(
                "the composed configuration sets {key} from no layer the Controller can judge"
            );
            let evidence = vec![("key", string(key)), ("value", value.clone())];
            return Err(refused(message, evidence));
        }
    }
    let leaves: HashMap<String, Value> = flatten(config, "").into_iter().collect();
    for (name, origin) in sorted(origins) {
        // The layer, or `{name: <the layer>, version: ...}` around it.
        let source = origin.get("name").unwrap_or(origin);
        let kind = source.get("type").unwrap_or(&NONE);
        if is_text(kind, "packagedDefaults") {
            continue;
        }
        let value = leaves.get(name).unwrap_or(&NONE);
        hashable(kind, "set element")?;
        let is_allowed = ORIGIN_ALLOWED.iter().any(|allowed| is_text(kind, allowed));
        let sets = if !is_allowed && !is_approved(name, value) {
            format!("sets {name} from a {} layer", kind.py_str()?)
        } else {
            let top = name.split('.').next().unwrap_or_default();
            let is_skill = name.starts_with("skills.") && name != "skills.bundled.enabled";
            if !is_forbidden(top) && !is_skill {
                continue;
            }
            format!("sets {name}")
        };
        let evidence = vec![
            ("key", string(name)),
            ("value", value.clone()),
            ("source", origin.clone()),
        ];
        return Err(refused(
            format!("the composed configuration {sets}"),
            evidence,
        ));
    }
    Ok(())
}

/// The refusal of a value that differs: it names the first leaf that differs and is set, else the first
/// that is missing.
fn differs(
    key: &str,
    wanted: &Value,
    got: &Value,
    origins: &[(String, Value)],
) -> Result<ReviewError> {
    let unset = string(UNSET);
    let wanted: HashMap<_, _> = flatten(wanted, key).into_iter().collect();
    let got: HashMap<_, _> = flatten(got, key).into_iter().collect();
    let names: BTreeSet<&String> = wanted.keys().chain(got.keys()).collect();
    let differing: Vec<&String> = names
        .into_iter()
        .filter(|leaf| wanted.get(*leaf).unwrap_or(&unset) != got.get(*leaf).unwrap_or(&unset))
        .collect();
    let set = differing.iter().find(|leaf| got.contains_key(**leaf));
    let leaf = set.or(differing.first()).map_or(key, |leaf| leaf.as_str());
    let message = format!(
        "the composed configuration sets {leaf} to {}, expected {}",
        got.get(leaf).unwrap_or(&unset).py_repr()?,
        wanted.get(leaf).unwrap_or(&unset).py_repr()?,
    );
    let evidence = vec![
        ("key", string(leaf)),
        ("value", got.get(leaf).unwrap_or(&NONE).clone()),
        ("source", origin(origins, leaf).clone()),
    ];
    Ok(refused(message, evidence))
}

/// Refuses a layer of an unknown type, one that carries what its type may not, a project layer that is
/// on, and a user layer that is not the private home's.
pub fn check_layers(layers: &[Value], codex_home: Option<&Path>) -> Result<()> {
    for layer in layers {
        let name = layer.get("name").unwrap_or(&NONE);
        let kind = name.get("type").unwrap_or(&NONE);
        hashable(kind, "dict key")?;
        let mut sources = CONFIG_SOURCES.iter();
        let Some((kind, disposition)) = sources.find(|(source, _)| is_text(kind, source)) else {
            let shown = kind.py_repr()?;
            let message =
                format!("the composed configuration has a layer of the unknown type {shown}");
            let evidence = vec![("entry", string(kind.py_str()?)), ("source", name.clone())];
            return Err(refused(message, evidence));
        };
        let refused_layer = |message: String, key: Option<String>| {
            let mut evidence = vec![("entry", string(*kind))];
            evidence.extend(key.map(|key| ("key", string(key))));
            evidence.push(("source", name.clone()));
            Err(refused(message, evidence))
        };
        let config = layer.get("config").filter(|config| config.truthy());
        match (disposition, config) {
            (Disposition::Absent, Some(_)) => {
                return refused_layer(format!("the {kind} layer carries configuration"), None);
            }
            (Disposition::Managed, Some(config)) => {
                let leaves = flatten(config, "").into_iter();
                // A leaf without a name, such as a `config` that is a text, is passed over.
                let extra = leaves.filter(|(leaf, v)| !leaf.is_empty() && !is_approved(leaf, v));
                if let Some(leaf) = extra.map(|(leaf, _)| leaf).min() {
                    let message =
                        format!("the {kind} layer sets {leaf}, which no managed layer may supply");
                    return refused_layer(message, Some(leaf));
                }
            }
            _ => {}
        }
        let is_disabled = layer.get("disabledReason").is_some_and(Value::truthy);
        if *kind == "project" && !is_disabled {
            return refused_layer("a project layer is enabled".to_owned(), None);
        }
        if let (&"user", Some(home)) = (kind, codex_home) {
            let own = string(path_text(&home.join("config.toml")));
            if name.get("file") != Some(&own) {
                let message = "the user layer is not the minimal home's config.toml";
                return refused_layer(message.to_owned(), None);
            }
        }
    }
    Ok(())
}
