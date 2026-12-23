//! Port of `controller/harness.py`: the harness table.

use crate::errors::{ControllerError, ErrorKind};
use crate::value::Value;
use workflow_core::pyfmt::{py_repr_list, py_repr_str};
/// Harness role names.
pub const WORKER: &str = "worker";
pub const REVIEWER: &str = "reviewer";
pub const FUNCTIONAL_TESTER: &str = "functional-tester";
pub const LOCAL_REVIEWER: &str = "local-reviewer";
pub const LOCAL_APPLIER: &str = "local-applier";
pub const IMPLEMENTER: &str = "implementer";
/// Harness usage reporting modes.
pub const USAGE_REPORTED: &str = "reported";
pub const USAGE_DERIVED: &str = "derived";
pub const USAGE_NONE: &str = "none";
/// The capabilities and identity of a harness.
#[derive(Debug, PartialEq, Eq)]
pub struct HarnessAdapter {
    pub name: &'static str,
    pub reviewer_name: Option<&'static str>,
    pub family: &'static str,
    pub roles: &'static [&'static str],
    pub can_restrict_agents: bool,
    pub can_restrict_tools: bool,
    pub usage: &'static str,
    pub pinned_version: &'static str,
    pub fails_closed_on_unknown_version: bool,
    pub build_verification: Option<&'static str>,
    pub models: &'static [&'static str],
    pub efforts: &'static [&'static str],
}

impl HarnessAdapter {
    /// Refuse a role this adapter does not declare.
    pub fn require_role(&self, role: &str) -> Result<(), ControllerError> {
        if self.roles.contains(&role) {
            return Ok(());
        }
        let roles: Vec<String> = self.roles.iter().map(|r| (*r).into()).collect();
        Err(ControllerError::new(
            ErrorKind::HarnessRoleError,
            format!(
                "harness {} cannot take the {} role; it declares {}",
                py_repr_str(self.name),
                py_repr_str(role),
                py_repr_list(&roles)
            ),
        )
        .with_evidence(vec![
            ("harness".into(), Value::Str(self.name.into())),
            ("role".into(), Value::Str(role.into())),
            (
                "declared_roles".into(),
                Value::List(roles.into_iter().map(Value::Str).collect()),
            ),
        ]))
    }
}

/// The Claude Code adapter.
pub static CLAUDE_CODE: HarnessAdapter = HarnessAdapter {
    name: "claude-code",
    reviewer_name: Some("claude"),
    family: "anthropic",
    roles: &[
        WORKER,
        IMPLEMENTER,
        LOCAL_REVIEWER,
        LOCAL_APPLIER,
        REVIEWER,
        FUNCTIONAL_TESTER,
    ],
    can_restrict_agents: true,
    can_restrict_tools: true,
    usage: USAGE_REPORTED,
    pinned_version: "2.1.296 (Claude Code)",
    fails_closed_on_unknown_version: true,
    build_verification: Some("verify-claude"),
    models: &[
        "claude-opus-5-5",
        "claude-sonnet-5-5",
        "claude-haiku-5-5",
        "claude-fable-5-1",
        "opus",
        "sonnet",
        "haiku",
    ],
    efforts: &["low", "medium", "high", "xhigh", "max"],
};

/// The Codex adapter.
pub static CODEX: HarnessAdapter = HarnessAdapter {
    name: "codex",
    reviewer_name: Some("codex"),
    family: "openai",
    roles: &[
        IMPLEMENTER,
        LOCAL_REVIEWER,
        LOCAL_APPLIER,
        REVIEWER,
        FUNCTIONAL_TESTER,
    ],
    can_restrict_agents: true,
    can_restrict_tools: true,
    usage: USAGE_DERIVED,
    pinned_version: "codex-cli 0.163.0",
    fails_closed_on_unknown_version: true,
    build_verification: Some("verify-codex"),
    models: &["gpt-6.1-sol"],
    efforts: &["high", "xhigh"],
};

/// The closed adapter registry in declaration order.
pub static ADAPTERS: &[&HarnessAdapter] = &[&CLAUDE_CODE, &CODEX];
/// Reviewer names and their provider families.
pub const REVIEWER_FAMILY: &[(&str, &str)] = &[("claude", "anthropic"), ("codex", "openai")];
/// Find an adapter by name or reviewer name.
pub fn get(name: &str) -> Result<&'static HarnessAdapter, ControllerError> {
    if let Some(adapter) = ADAPTERS
        .iter()
        .find(|a| a.name == name)
        .or_else(|| ADAPTERS.iter().find(|a| a.reviewer_name == Some(name)))
    {
        return Ok(adapter);
    }
    let registered: Vec<String> = ADAPTERS.iter().map(|a| a.name.to_owned()).collect();
    Err(ControllerError::new(
        ErrorKind::UnknownHarnessError,
        format!(
            "no harness named {}; registered: {}",
            py_repr_str(name),
            py_repr_list(&registered)
        ),
    )
    .with_evidence(vec![
        ("harness".into(), Value::Str(name.into())),
        (
            "registered".into(),
            Value::List(registered.into_iter().map(Value::Str).collect()),
        ),
    ]))
}

/// Find an adapter and require the given role.
pub fn for_role(name: &str, role: &str) -> Result<&'static HarnessAdapter, ControllerError> {
    let adapter = get(name)?;
    adapter.require_role(role)?;
    Ok(adapter)
}

/// Return the worker adapter.
pub fn worker_adapter() -> &'static HarnessAdapter {
    &CLAUDE_CODE
}
