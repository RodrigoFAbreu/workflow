//! The operation of the protocol client: `protocol.call`, whose first argument names the function.
//! `rust/parity/components/controller/adapters/contract_wrappers.py` is its Python side.

use std::ffi::OsString;
use std::path::Path;

use workflow_core::pyfmt::digest::sha256_hex;

use super::contract::{dict, entries, interrupts, list, option, text_option};
use super::gitops::seconds;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::protocol::{
    self, Action, Artifact, Basis, Check, Decision, Describe, Digests, Envelope, ExternalResult,
    Identity, PhaseIdentity, Reconciliation, Refusal, Verify, Worker,
};
use crate::value::Value;
use crate::workflow_contract;

pub(super) const OPS: &[(&str, Op)] = &[("protocol.call", client)];

fn client(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    let first = args.optional(1, "first").unwrap_or(&Value::None);
    let returned = |value: Value| Ok(Outcome::Value(value));
    match name {
        "constants" => return returned(constants()),
        "qualifying_script_keys" => {
            return returned(protocol::qualifying_script_keys(first).shown());
        }
        "protocol_script_listed" => {
            return returned(Value::Bool(protocol::protocol_script_listed(first)));
        }
        "managed_word" => {
            let keys = list(first)?;
            let word = protocol::managed_word(keys.iter().map(String::as_str));
            return returned(Value::Str(word.to_owned()));
        }
        "parse_decision" => {
            return Ok(match protocol::parse_decision(first) {
                Ok(decision) => Outcome::Value(decision.shown()),
                Err(error) => error.into(),
            });
        }
        _ => {}
    }
    let root = Path::new(text(first)?);
    let interrupts = interrupts(args)?;
    let expected: Option<Digests> = option(args, "expected_digests")
        .map(entries)
        .transpose()?
        .map(|items| items.into_iter().collect());
    let options = protocol::Options {
        timeout: option(args, "timeout").map(seconds).transpose()?,
        expected_digests: expected.as_ref(),
        interrupts: &interrupts,
    };
    let argument = |index: usize| match args.optional(index, "") {
        None | Some(Value::None) => Ok(None),
        Some(value) => text(value).map(Some),
    };
    let needed = |index: usize| {
        argument(index)?.ok_or_else(|| BadRequest(format!("argument {index} is missing")))
    };
    fn shown(value: impl Shown) -> Value {
        value.shown()
    }
    let answer = match name {
        "read_managed" => protocol::read_managed(root),
        "script_set" => {
            let managed = args.required(2, "managed")?;
            let verify = !matches!(option(args, "verify_record"), Some(Value::Bool(false)));
            protocol::script_set(root, managed, verify).map(|set| {
                let sources = set.sources.into_iter();
                let read = sources
                    .map(|(key, data)| (key, sha256_hex(&data)))
                    .collect();
                dict(vec![
                    ("sources", pairs(read)),
                    ("digests", set.digests.shown()),
                ])
            })
        }
        "managed_digests" => protocol::managed_digests(root).map(shown),
        "run" => {
            let more = args.optional(3, "args").map(list).transpose()?;
            let more: Vec<OsString> = more.into_iter().flatten().map(Into::into).collect();
            protocol::run(root, needed(2)?, &more, options).map(shown)
        }
        "describe" => protocol::describe(root, options).map(shown),
        "identity" => protocol::identity(root, options).map(shown),
        "verify" => protocol::verify(root, options).map(shown),
        "resolve_artifact" => {
            protocol::resolve_artifact(root, needed(2)?, needed(3)?, options).map(shown)
        }
        "next_action" => {
            let expected = text_option(args, "expect_state_identity")?;
            protocol::next_action(root, argument(2)?, expected, options).map(shown)
        }
        "reconcile" => {
            protocol::reconcile(root, Path::new(needed(2)?), argument(3)?, options).map(shown)
        }
        "record_external_result" => protocol::record_external_result(
            root,
            needed(2)?,
            needed(3)?,
            Path::new(needed(4)?),
            text_option(args, "run_ref")?,
            options,
        )
        .map(shown),
        other => return Err(BadRequest(format!("unknown function {other:?}"))),
    };
    Ok(match answer {
        Ok(value) => Outcome::Value(value),
        Err(error) => error.into(),
    })
}

fn constants() -> Value {
    let names = |names: &[&str]| names.to_vec().shown();
    dict(vec![
        (
            "PROTOCOL_MAJOR",
            Value::int(protocol::PROTOCOL_MAJOR.into()),
        ),
        ("SCRIPT_KEY", protocol::SCRIPT_KEY.shown()),
        ("INSTALLATION_RECORD", protocol::INSTALLATION_RECORD.shown()),
        (
            "NATIVE_EXECUTABLE_KEY",
            protocol::NATIVE_EXECUTABLE_KEY.shown(),
        ),
        ("KNOWN_ERROR_CODES", listed(&protocol::KNOWN_ERROR_CODES)),
        ("KNOWN_ACTION_IDS", listed(&protocol::KNOWN_ACTION_IDS)),
        ("UNKNOWN_VALUE", protocol::UNKNOWN_VALUE.shown()),
        ("VERDICT_KINDS", names(&protocol::VERDICT_KINDS)),
        ("RESULT_KINDS", names(&protocol::RESULT_KINDS)),
        (
            "EXTERNAL_RESULT_OUTCOMES",
            names(&protocol::EXTERNAL_RESULT_OUTCOMES),
        ),
        (
            "QUERY_TIMEOUT_SECONDS",
            Value::Str(workflow_contract::query_timeout_seconds().py_str()),
        ),
        (
            "PRIVATE_EXECUTABLE_VAR",
            workflow_contract::PRIVATE_EXECUTABLE_VAR.shown(),
        ),
        ("OWNERSHIP_VAR", workflow_contract::OWNERSHIP_VAR.shown()),
    ])
}

fn listed(names: &std::collections::BTreeSet<String>) -> Value {
    names.iter().cloned().collect::<Vec<_>>().shown()
}

/// `dataclasses.asdict` of a result.
pub(super) trait Shown {
    fn shown(self) -> Value;
}

impl Shown for Value {
    fn shown(self) -> Value {
        self
    }
}

impl Shown for bool {
    fn shown(self) -> Value {
        Value::Bool(self)
    }
}

impl Shown for String {
    fn shown(self) -> Value {
        Value::Str(self)
    }
}

impl Shown for &str {
    fn shown(self) -> Value {
        Value::Str(self.to_owned())
    }
}

impl<T: Shown> Shown for Option<T> {
    fn shown(self) -> Value {
        self.map_or(Value::None, Shown::shown)
    }
}

impl<T: Shown> Shown for Vec<T> {
    fn shown(self) -> Value {
        Value::List(self.into_iter().map(Shown::shown).collect())
    }
}

fn pairs(items: Vec<(String, String)>) -> Value {
    let items = items.into_iter().map(|(key, value)| (key, value.shown()));
    Value::Dict(items.collect())
}

impl Shown for Digests {
    fn shown(self) -> Value {
        pairs(self.into_iter().collect())
    }
}

/// Each field by its own name.
macro_rules! shown_fields {
    ($type:ty: $($field:ident),+) => {
        impl Shown for $type {
            fn shown(self) -> Value {
                dict(vec![$((stringify!($field), self.$field.shown())),+])
            }
        }
    };
}

shown_fields!(Refusal: code, message, retryable, native);
shown_fields!(Worker: role, fresh_session, independent_of, user_only);
shown_fields!(PhaseIdentity: phase, state_identity);
shown_fields!(protocol::Reason: code, text, remedy);
shown_fields!(Artifact: kind, path, exists, basis);
shown_fields!(Identity: release, digests, describe);
shown_fields!(Check: id, status, detail);
shown_fields!(Decision: row, basis, snapshot, disposition, action, satisfied_by, alternatives, reason, raw);
shown_fields!(ExternalResult: outcome, stage, verdict, review_content_id, round, bundle_id, advisory, basis, refusal, raw, slot, fact_id, flow_id, identity);

impl Shown for Action {
    fn shown(self) -> Value {
        dict(vec![
            ("id", self.id.shown()),
            ("arguments", pairs(self.arguments)),
            ("invocation", self.invocation.shown()),
            ("worker", self.worker.shown()),
            ("allowed_results", self.allowed_results.shown()),
        ])
    }
}

impl Shown for Basis {
    fn shown(self) -> Value {
        dict(vec![
            ("work_item_id", self.work_item_id.shown()),
            ("state_revision", self.state_revision),
            ("state_identity", self.state_identity.shown()),
            ("phase", self.phase.shown()),
            ("head", self.head.shown()),
            ("checkpoints", pairs(self.checkpoints)),
        ])
    }
}

impl Shown for Describe {
    fn shown(self) -> Value {
        let capabilities = self.capabilities.into_iter();
        let capabilities = capabilities.map(|(name, values)| (name, Value::List(values)));
        dict(vec![
            ("workflow_release", self.workflow_release.shown()),
            ("protocol_version", self.protocol_version.shown()),
            (
                "supported_protocol_majors",
                Value::List(self.supported_protocol_majors),
            ),
            (
                "supported_governing_versions",
                self.supported_governing_versions.shown(),
            ),
            ("capabilities", Value::Dict(capabilities.collect())),
        ])
    }
}

impl Shown for Verify {
    fn shown(self) -> Value {
        let ids = |checks: Vec<&Check>| checks.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        let (warnings, advisories) = (ids(self.warnings()), ids(self.advisories()));
        dict(vec![
            ("healthy", self.healthy.shown()),
            ("checks", self.checks.shown()),
            ("warnings", warnings.shown()),
            ("advisories", advisories.shown()),
        ])
    }
}

impl Shown for Reconciliation {
    fn shown(self) -> Value {
        let reasons = self.invalid_reasons.into_iter();
        let reasons = reasons.map(|(code, text)| vec![code, text]);
        dict(vec![
            ("outcome", self.outcome.shown()),
            ("from_", self.from.shown()),
            ("to", self.to.shown()),
            ("evidence", self.evidence),
            ("invalid_reasons", reasons.collect::<Vec<_>>().shown()),
            ("basis", self.basis.shown()),
            ("next", self.next),
            ("raw", self.raw),
        ])
    }
}

impl Shown for Envelope {
    fn shown(self) -> Value {
        let ok = self.answer.is_ok();
        let (result, error) = match self.answer {
            Ok(result) => (Some(result), None),
            Err(refusal) => (None, Some(refusal)),
        };
        dict(vec![
            ("document", self.document),
            ("operation", self.operation.shown()),
            ("workflow_release", self.workflow_release.shown()),
            ("protocol_version", self.protocol_version.shown()),
            ("ok", ok.shown()),
            ("result", result.shown()),
            ("error", error.shown()),
            ("digests", self.digests.shown()),
        ])
    }
}
