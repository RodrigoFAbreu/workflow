//! Resolve a job's route and check its launcher registration.

use workflow_core::pyfmt::py_repr_str;

use super::{python_error, string, JobError, Result};
use crate::decision::{phase_to_wire, Decision};
use crate::errors::{ControllerError, ErrorKind};
use crate::harness;
use crate::routing::{self, ResolvedRoute, RoutingOptions};
use crate::value::Value;

/// Resolve the protocol route, or derive the role from the command and durable state.
pub fn worker_route(
    decision: &Decision,
    registry_complete: Option<bool>,
    options: &RoutingOptions,
) -> Result<ResolvedRoute> {
    let resolved = if let Some(info) = &decision.protocol {
        let role = info.route.as_deref().map_or(Value::None, string);
        let role = routing::check_role(&role).map_err(|error| python_error("ValueError", error))?;
        options.resolve(role)
    } else {
        let action = decision.action.as_ref().ok_or_else(|| {
            python_error(
                "AttributeError",
                "'NoneType' object has no attribute 'command'",
            )
        })?;
        let role = routing::role_for(
            &string(phase_to_wire(&decision.observed_phase)),
            &action.command,
            &registry_complete.map_or(Value::None, Value::Bool),
        )
        .map_err(JobError::Raised)?;
        options.resolve(role)
    };
    resolved.map_err(|error| python_error("ValueError", error))
}

/// Whether the route gives a review of the Workflow's own, of a plan or an implementation, to Codex.
pub fn is_codex_review_route(route: &ResolvedRoute) -> Result<bool> {
    is_codex_route(route, routing::LOCAL_REVIEW_ROLES)
}

/// Whether the route gives a checkpoint, or the last review of the implementer, to Codex.
pub fn is_codex_implement_route(route: &ResolvedRoute) -> Result<bool> {
    is_codex_route(route, routing::IMPLEMENT_ROLES)
}

/// Only the role and the harness count, not how the harness is started.
fn is_codex_route(route: &ResolvedRoute, roles: &[&str]) -> Result<bool> {
    Ok(roles.contains(&route.role.as_str()) && harness::get(&route.harness)?.name == "codex")
}

const LAUNCHERS: &[(&str, &str)] = &[
    ("claude-code", "implementer"),
    ("claude-code", "local-applier"),
    ("claude-code", "local-reviewer"),
    ("claude-code", "worker"),
    ("codex", "implementer"),
    ("codex", "local-applier"),
    ("codex", "local-reviewer"),
];

/// Check the launcher registry for the adapter role of this route.
pub fn launcher_error(entry: &ResolvedRoute) -> Result<Option<ControllerError>> {
    let role = routing::adapter_role(&entry.role)
        .ok_or_else(|| python_error("KeyError", py_repr_str(&entry.role)))?;
    let adapter = match harness::for_role(&entry.harness, role) {
        Ok(adapter) => adapter,
        Err(error) => return Ok(Some(error)),
    };
    if LAUNCHERS.contains(&(adapter.name, role)) {
        return Ok(None);
    }
    let error = ControllerError::new(
        ErrorKind::HarnessRoleError,
        format!(
            "harness {} declares the {} role but registers no launcher",
            py_repr_str(adapter.name),
            py_repr_str(role),
        ),
    )
    .with_evidence(crate::runtime::evidence(vec![
        ("harness", string(adapter.name)),
        ("role", string(role)),
        (
            "launchers",
            Value::List(
                LAUNCHERS
                    .iter()
                    .map(|(name, role)| Value::List(vec![string(*name), string(*role)]))
                    .collect(),
            ),
        ),
    ]));
    Ok(Some(error))
}
