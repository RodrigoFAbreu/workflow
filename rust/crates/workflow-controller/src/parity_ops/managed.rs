//! The operation of `managed_repo`: `managed.call`, whose first argument names the function.
//! `rust/parity/components/controller/adapters/repo_wrappers.py` is the Python side.

use std::ffi::OsStr;
use std::path::Path;

use super::contract::{dict, interrupts};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::errors::ControllerError;
use crate::managed_repo::{self, ManagedRepository};
use crate::protocol::PROTOCOL_MAJOR;
use crate::runtime::Raised;
use crate::value::Value;
use crate::workflow_contract::QueryError;

pub(super) const OPS: &[(&str, Op)] = &[("managed.call", call)];

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn path(value: &Path) -> Value {
    string(value.to_string_lossy())
}

pub(super) fn refused(error: &ControllerError) -> Value {
    dict(vec![
        ("code", string(error.kind.code())),
        ("message", string(&error.message)),
        ("evidence", Value::Dict(error.evidence.clone())),
    ])
}

fn repository(found: ManagedRepository) -> Value {
    let protocol = found.target_protocol.map_or(Value::None, |protocol| {
        dict(vec![
            ("major", Value::int(PROTOCOL_MAJOR.into())),
            ("version", string(protocol.version)),
            ("release", string(protocol.release)),
        ])
    });
    let digests = found.script_digests.map_or(Value::None, |digests| {
        let items = digests.into_iter();
        Value::Dict(items.map(|(key, value)| (key, string(value))).collect())
    });
    dict(vec![
        ("root", path(&found.root)),
        ("manifest", found.manifest),
        ("workflow_version", string(found.workflow_version)),
        ("profile", string(found.profile)),
        ("verify", found.verify.value()),
        ("status", found.status.value()),
        ("target_protocol", protocol),
        ("script_digests", digests),
        (
            "protocol_action_ids",
            found.protocol_action_ids.map_or(Value::None, Value::List),
        ),
        ("drift", found.drift.as_ref().map_or(Value::None, refused)),
    ])
}

pub(super) fn outcome(result: Result<Value, QueryError>) -> Outcome {
    match result {
        Ok(value) => Outcome::Value(value),
        Err(QueryError::Refused(error)) => error.into(),
        Err(QueryError::Raised(error)) => Outcome::Exception {
            class: error.class().to_owned(),
            message: error.message().to_owned(),
        },
        Err(QueryError::Interrupted) => Outcome::Exception {
            class: "KeyboardInterrupt".to_owned(),
            message: String::new(),
        },
    }
}

pub(super) fn raised(error: Raised) -> QueryError {
    match error {
        Raised::Refusal(error) => QueryError::Refused(error),
        Raised::Exception(error) => QueryError::Raised(error),
    }
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    if name == "managed_constants" {
        let list = |items: &[&str]| Value::List(items.iter().map(|item| string(*item)).collect());
        return Ok(Outcome::Value(dict(vec![
            ("MANAGER_ENV", string(managed_repo::MANAGER_ENV)),
            (
                "SUPPORTED_WORKFLOW_LINES",
                list(&managed_repo::SUPPORTED_WORKFLOW_LINES),
            ),
            (
                "VALIDATED_WORKFLOW_RELEASES",
                list(&managed_repo::VALIDATED_WORKFLOW_RELEASES),
            ),
            (
                "SUPPORTED_PROFILES",
                list(&managed_repo::SUPPORTED_PROFILES),
            ),
            (
                "REFERENCE_WORKFLOW_RELEASE",
                string(managed_repo::REFERENCE_WORKFLOW_RELEASE),
            ),
        ])));
    }
    let root = Path::new(text(args.required(1, "path")?)?);
    let result = match name {
        "inspect" | "inspect_for_resume" => {
            let manager = match args.optional(2, "manager_bin") {
                None | Some(Value::None) => None,
                Some(value) => Some(OsStr::new(text(value)?)),
            };
            let interrupts = interrupts(args)?;
            let inspect = if name == "inspect" {
                managed_repo::inspect
            } else {
                managed_repo::inspect_for_resume
            };
            inspect(root, manager, &interrupts).map(repository)
        }
        "installed_workflow_version" => managed_repo::installed_workflow_version(root)
            .map(string)
            .map_err(raised),
        "resolve_repository_root" => managed_repo::resolve_repository_root(root)
            .map(|found| path(&found))
            .map_err(raised),
        name => return Err(BadRequest(format!("no function {name}"))),
    };
    Ok(outcome(result))
}
