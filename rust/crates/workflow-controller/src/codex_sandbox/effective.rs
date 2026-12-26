//! The configuration that Codex composes for a job, and its comparison with the one that the
//! command line and the profile ask for.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::errors::WorkflowError;

use super::{
    check_compose_argv, check_home, compose_argv, profile_toml, required_overrides, string, Launch,
    Role, Run, SandboxLayout,
};
use crate::gitrepo::Environment;
use crate::pytoml;
use crate::review::compose::{compose_requests, read_composed};
use crate::review::effective::{check_sources, refused, UNSET};
use crate::review::{
    check_layers, flatten, lookup, origin, Bounds, EffectivePlan, Result, DISABLED_FEATURES,
    FORBIDDEN_EFFECTIVE_KEYS,
};
use crate::value::Value;
use crate::workflow_contract::set;

/// The keys that the sandbox sets itself; their whole value is compared instead.
const OWN_KEYS: [&str; 2] = ["permissions", "default_permissions"];
const NONE: Value = Value::None;

/// The values that a reviewer's configuration has whatever it is launched for, without its sandbox.
fn scalars() -> Vec<(String, Value)> {
    const LAUNCH_KEYS: [&str; 6] = [
        "sandbox_mode",
        "model",
        "model_reasoning_effort",
        "service_tier",
        "sandbox_workspace_write",
        "projects",
    ];
    let plan = EffectivePlan {
        model: "",
        effort: "",
        tree: Path::new(""),
        tmpdir: Path::new(""),
        codex_home: None,
    };
    let policy = crate::review::effective_policy(&plan).into_iter();
    let policy = policy.filter(|(key, _)| !LAUNCH_KEYS.contains(key));
    policy.map(|(key, value)| (key.to_owned(), value)).collect()
}

/// The policy of a command line with these overrides, each read back as TOML, and of this profile. So
/// what is expected cannot differ from what is asked for.
fn policy_of(overrides: &[String], profile: &str) -> Result<Vec<(String, Value)>, WorkflowError> {
    let mut policy = scalars();
    for item in overrides {
        let key = item.split('=').next().unwrap_or_default();
        let read = pytoml::loads(item)?;
        let value = lookup(&read, key).clone();
        match key.split_once('.') {
            Some((table, leaf)) if !policy.iter().any(|(name, _)| name == key) => {
                let own = policy.iter_mut().find(|(name, _)| name == table);
                if let Some((_, Value::Dict(leaves))) = own {
                    set(leaves, leaf, value);
                } else {
                    let leaves = Value::Dict(vec![(leaf.to_owned(), value)]);
                    set(&mut policy, table, leaves);
                }
            }
            _ => set(&mut policy, key, value),
        }
    }
    let profile = pytoml::loads(profile)?;
    let permissions = lookup(&profile, "permissions").clone();
    set(&mut policy, "permissions", permissions);
    set(&mut policy, "sandbox_mode", Value::None);
    set(&mut policy, "sandbox_workspace_write", Value::None);
    Ok(policy)
}

/// Each value that the composed configuration of the job must have, tables whole. `None` is unset.
pub fn effective_policy<R: Role>(
    layout: &SandboxLayout<R>,
    roots: &[PathBuf],
    launch: &Launch,
) -> Result<Vec<(String, Value)>> {
    let profile = profile_toml(layout, roots)?;
    Ok(policy_of(&required_overrides(layout, launch)?, &profile)?)
}

/// The origin of `leaf`: its own or that of a leaf below it, else that of the nearest table around it,
/// because Codex reports leaves that were set together under the name of their table.
pub fn origin_of<'a>(origins: &'a [(String, Value)], leaf: &str) -> &'a Value {
    let mut found = origin(origins, leaf);
    let mut name = leaf;
    while let (Value::None, Some((table, _))) = (found, name.rsplit_once('.')) {
        name = table;
        let own = origins.iter().find(|(key, _)| key == name);
        found = own.map_or(&NONE, |(_, origin)| origin);
    }
    found
}

/// The leaves of `value` that are set. A null is not, nor is a table or list that is empty and the whole
/// value; one that is empty below the key is set.
pub fn set_leaves(value: &Value, key: &str) -> HashMap<String, Value> {
    let is_unset = |leaf: &str, value: &Value| match value {
        Value::None => true,
        Value::List(_) | Value::Dict(_) => leaf == key && !value.truthy(),
        _ => false,
    };
    let leaves = flatten(value, key).into_iter();
    leaves
        .filter(|(leaf, value)| !is_unset(leaf, value))
        .collect()
}

/// Refuses a composed configuration, the answer to `config/read` with its layers, that is not the one of
/// [`effective_policy`]: a leaf that differs or was added, a layer that is unknown or carries what it may
/// not, a key that only the packaged defaults may set, or a disabled feature that is on.
pub fn check_effective<R: Role>(
    composed: &Value,
    layout: &SandboxLayout<R>,
    roots: &[PathBuf],
    launch: &Launch,
) -> Result<()> {
    let (Some(config @ Value::Dict(_)), Some(Value::Dict(origins)), Some(Value::List(layers))) = (
        composed.get("config"),
        composed.get("origins"),
        composed.get("layers"),
    ) else {
        let message = "the composed configuration is not a config/read result with layers";
        return Err(refused(message.to_owned(), vec![]));
    };
    check_layers(layers, Some(&layout.codex_home()))?;
    for (key, wanted) in effective_policy(layout, roots, launch)? {
        compare(&key, &wanted, lookup(config, &key), origins)?;
    }
    check_sources(config, origins, |top| {
        FORBIDDEN_EFFECTIVE_KEYS.contains(&top) && !OWN_KEYS.contains(&top)
    })?;
    let features = lookup(config, "features");
    for feature in DISABLED_FEATURES {
        match features.get(feature) {
            None | Some(Value::Bool(false)) => {}
            Some(value) => {
                let key = format!("features.{feature}");
                let shown = value.py_repr()?;
                let message = format!("the composed configuration sets {key} to {shown}");
                let evidence = vec![
                    ("key", string(key.as_str())),
                    ("value", value.clone()),
                    ("source", origin(origins, &key).clone()),
                ];
                return Err(refused(message, evidence));
            }
        }
    }
    Ok(())
}

/// Refuses a value of `key` whose leaves are not the wanted ones. The refusal names the first leaf that
/// differs and is set, else the first that is missing.
fn compare(key: &str, wanted: &Value, got: &Value, origins: &[(String, Value)]) -> Result<()> {
    let (wanted, got) = (set_leaves(wanted, key), set_leaves(got, key));
    if wanted == got {
        return Ok(());
    }
    let unset = string(UNSET);
    let names: BTreeSet<&String> = wanted.keys().chain(got.keys()).collect();
    let differing: Vec<&String> = names
        .into_iter()
        .filter(|leaf| wanted.get(*leaf).unwrap_or(&unset) != got.get(*leaf).unwrap_or(&unset))
        .collect();
    let set = differing.iter().find(|leaf| got.contains_key(**leaf));
    let Some(leaf) = set.or(differing.first()) else {
        // An added leaf with the very text that stands for an unset one: Python finds none that differs.
        return Err(WorkflowError::builtin("IndexError", "list index out of range").into());
    };
    let message = format!(
        "the composed configuration sets {leaf} to {}, expected {}",
        got.get(*leaf).unwrap_or(&unset).py_repr()?,
        wanted.get(*leaf).unwrap_or(&unset).py_repr()?,
    );
    let evidence = vec![
        ("key", string(leaf.as_str())),
        ("value", got.get(*leaf).unwrap_or(&NONE).clone()),
        ("source", origin_of(origins, leaf).clone()),
    ];
    Err(refused(message, evidence))
}

/// Has Codex compose the configuration of the job and refuses one that differs. The home is checked in
/// between, because Codex writes into it. It needs no credential and no model. `roots` and `launch` are
/// those of the build. A caller runs this and [`super::check_launch`] before each launch.
#[expect(clippy::too_many_arguments)]
pub fn check_composed<R: Role>(
    layout: &SandboxLayout<R>,
    config_text: &str,
    roots: &[PathBuf],
    binary: &Path,
    env: &Environment,
    launch: &Launch,
    run: Run,
    timeout: Duration,
) -> Result<()> {
    let command = compose_argv(layout, binary, launch)?;
    check_compose_argv(&command, layout, launch)?;
    let tree = layout.tree();
    let requests = compose_requests(&tree)?;
    let bounds = Bounds {
        cwd: &tree,
        env,
        timeout,
        stdin_text: Some(&requests),
    };
    let composed = read_composed(&run(&command, &bounds)?)?;
    check_home(layout, config_text)?;
    check_effective(&composed, layout, roots, launch)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected policy follows the command line, also when that changes.
    #[test]
    fn the_expected_policy_follows_the_argv_constructor() {
        let layout = crate::codex_sandbox::TesterLayout::new(Path::new("/r"), "job1");
        let profile = profile_toml(&layout, &[]).unwrap();
        let mut pinned = required_overrides(&layout, &Launch::default()).unwrap();
        let approval = |pinned: &[String]| {
            let policy = Value::Dict(policy_of(pinned, &profile).unwrap());
            policy.get("approval_policy").cloned()
        };
        assert_eq!(approval(&pinned), Some(string("never")));
        let item = pinned.iter_mut();
        let mut item = item.filter(|item| item.starts_with("approval_policy="));
        *item.next().unwrap() = r#"approval_policy="on-request""#.to_owned();
        assert_eq!(approval(&pinned), Some(string("on-request")));
    }
}
