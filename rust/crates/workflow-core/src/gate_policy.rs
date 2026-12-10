//! The pure half of `workflow_gate_policy.py` (port slice GP-1): the closed schema of
//! `GATE_POLICY.json`, the resolved (flat) form, the canonical digest, the stricter/looser
//! comparison, the adoption confirmation, the shape of the two state records, the
//! resolved-form helpers the provenance checks share, the adoption's lowering and the two byte
//! parsers. Nothing here runs git, reads a file or reads the clock; the history, the
//! provenance and the effective policy are slice GP-2 ([`crate::gate_policy_history`]).
//!
//! Every argument an agent or a person can write (a policy file, a state record) is a decoded
//! JSON value, and a wrong type raises CPython 3.14's own exception (D-011). The gates and the
//! evidence helpers are [`crate::gate_policy_evidence`].
//!
//! [`GatePolicy`] is the native implementation of the two seams the state validators and the
//! review-stage audit take ([`GatePolicyChecks`], [`ReviewGatePolicy`]).

use std::path::Path;

use serde_json::{Map, Value};

use crate::errors::WorkflowError;
use crate::gate_policy_constants as c;
use crate::gate_policy_history::{self as hist, Gp, GpCache};
use crate::git::GitRunner;
use crate::json::compact_sorted_bytes;
use crate::pure_state::review_audit::ReviewGatePolicy;
use crate::pure_state::validate_gate::GatePolicyChecks;
use crate::pyconst::Lit;
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::py_sorted;
use crate::pyfmt::ops::py_subscript;
use crate::pyfmt::setorder::frozenset_of;
use crate::pyfmt::{
    decode_utf8_strict, py_eq, py_int, py_repr_list, py_repr_str, py_repr_value, py_str_value,
    py_strip, py_truthy, py_type_name,
};
use crate::pyjson::{loads, LoadsError};

type R<T> = Result<T, WorkflowError>;

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

// ---------------------------------------------------------------------------------------------
// the constants, read from the generated table
// ---------------------------------------------------------------------------------------------

/// The kind of a resolved leaf (`FIELDS`' third column): `bool` (true is stricter) or `set`
/// (a larger set is stricter).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Set,
}

/// `FIELDS`: every resolved leaf as `(gate or section, key, kind)`, in source order.
pub fn fields() -> Vec<(&'static str, &'static str, Kind)> {
    let Lit::Seq(rows) = c::FIELDS else {
        unreachable!("FIELDS is a tuple")
    };
    rows.iter()
        .map(|row| match row {
            Lit::Seq([Lit::Str(section), Lit::Str(key), Lit::Str(kind)]) => (
                *section,
                *key,
                if *kind == "bool" {
                    Kind::Bool
                } else {
                    Kind::Set
                },
            ),
            other => unreachable!("a FIELDS row is a 3-tuple of str, not {other:?}"),
        })
        .collect()
}

/// The dotted names of `FIELDS` (`"plan_approval.human"`, ...), in source order.
pub fn field_names() -> Vec<String> {
    fields()
        .into_iter()
        .map(|(section, key, _)| format!("{section}.{key}"))
        .collect()
}

fn map_lookup(map: Lit, key: &str) -> Lit {
    let Lit::Map(entries) = map else {
        unreachable!("a dict constant")
    };
    entries
        .iter()
        .find(|(k, _)| matches!(k, Lit::Str(k) if *k == key))
        .map(|(_, v)| *v)
        .unwrap_or_else(|| unreachable!("{key} is a key of the constant"))
}

fn strs(lit: Lit) -> Vec<&'static str> {
    let Lit::Seq(items) = lit else {
        unreachable!("a sequence constant")
    };
    items
        .iter()
        .map(|i| match i {
            Lit::Str(s) => *s,
            other => unreachable!("a str element, not {other:?}"),
        })
        .collect()
}

/// `_GATE_KEYS[gate]`, the keys a gate body may hold.
pub fn gate_keys(gate: &str) -> Vec<&'static str> {
    strs(map_lookup(c::_GATE_KEYS, gate))
}

/// `_ALWAYS_HUMAN[gate]`: the governing versions under which the gate is always human.
pub fn always_human(gate: &str) -> Vec<&'static str> {
    strs(map_lookup(c::_ALWAYS_HUMAN, gate))
}

/// `STAGE_GATE[stage]`.
pub fn stage_gate(stage: &str) -> Option<&'static str> {
    let Lit::Map(entries) = c::STAGE_GATE else {
        unreachable!("STAGE_GATE is a dict")
    };
    entries.iter().find_map(|(k, v)| match (k, v) {
        (Lit::Str(k), Lit::Str(v)) if *k == stage => Some(*v),
        _ => None,
    })
}

/// `DEFAULT_POLICY`, the built-in default raw policy.
pub fn default_policy() -> Value {
    c::DEFAULT_POLICY.to_value()
}

/// `DEFAULT_RESOLVED = resolve_policy(DEFAULT_POLICY)`.
pub fn default_resolved() -> Value {
    resolve_policy(&default_policy()).expect("the default policy is valid")
}

/// `ALL_HUMAN_RESOLVED = resolve_policy(ALL_HUMAN_POLICY)`.
pub fn all_human_resolved() -> Value {
    resolve_policy(&c::ALL_HUMAN_POLICY.to_value()).expect("the all-human policy is valid")
}

/// `repr(sorted(values))` of a str set constant.
fn sorted_repr(values: &[&str]) -> String {
    let mut sorted: Vec<String> = values.iter().map(|s| (*s).to_owned()).collect();
    sorted.sort();
    py_repr_list(&sorted)
}

/// `sorted(set(keys) - known)` for the str keys of a dict.
fn sorted_unknown<'a>(keys: impl Iterator<Item = &'a String>, known: &[&str]) -> Vec<&'a String> {
    let mut out: Vec<&String> = keys.filter(|k| !known.contains(&k.as_str())).collect();
    out.sort();
    out
}

/// `sorted(set(keys) ^ expected)` for the str keys of a dict.
fn sorted_symmetric(keys: &Map<String, Value>, expected: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = keys
        .keys()
        .filter(|k| !expected.contains(&k.as_str()))
        .cloned()
        .collect();
    out.extend(
        expected
            .iter()
            .filter(|e| !keys.contains_key(**e))
            .map(|e| (*e).to_owned()),
    );
    out.sort();
    out
}

// ---------------------------------------------------------------------------------------------
// the regexes (`re.match` lets `$` match before one final newline; `re.fullmatch` does not)
// ---------------------------------------------------------------------------------------------

fn flow_id_whole(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// `FLOW_ID_RE.match(s)` (`^[a-z0-9][a-z0-9_-]{0,63}$`).
pub fn flow_id_matches(s: &str) -> bool {
    flow_id_whole(s) || s.strip_suffix('\n').is_some_and(flow_id_whole)
}

/// `re.fullmatch(r"[0-9a-f]{64}", s)`.
pub fn hex64_full(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `_SHA256_RE.match(s)` (`^[0-9a-f]{64}$`).
pub fn sha256_re_matches(s: &str) -> bool {
    hex64_full(s) || s.strip_suffix('\n').is_some_and(hex64_full)
}

// ---------------------------------------------------------------------------------------------
// schema, default, resolved form
// ---------------------------------------------------------------------------------------------

fn is_py_int(v: &Value) -> bool {
    matches!(v, Value::Number(_))
}

/// `_string_list(value, label, errors, allowed=..., pattern=FLOW_ID_RE or None)`.
fn string_list(
    value: &Value,
    label: &str,
    errors: &mut Vec<String>,
    allowed: Option<&[&str]>,
    pattern: bool,
) {
    let Value::Array(items) = value else {
        errors.push(format!("{label} must be a list"));
        return;
    };
    let mut seen: Vec<&str> = Vec::new();
    for item in items {
        let Value::String(s) = item else {
            errors.push(format!(
                "{label} entries must be strings, got {}",
                py_repr_value(item)
            ));
            continue;
        };
        if seen.contains(&s.as_str()) {
            errors.push(format!("{label} lists {} twice", py_repr_str(s)));
        }
        seen.push(s);
        if let Some(allowed) = allowed {
            if !allowed.contains(&s.as_str()) {
                errors.push(format!(
                    "{label} entry {} is not one of {}",
                    py_repr_str(s),
                    sorted_repr(allowed)
                ));
            }
        }
        if pattern && !flow_id_matches(s) {
            errors.push(format!(
                "{label} entry {} does not match {}",
                py_repr_str(s),
                c::FLOW_ID_RE.pattern
            ));
        }
    }
}

/// `policy_errors(policy)` (line 148): every way `policy` breaks the closed schema, in a stable
/// order; empty when it is valid.
pub fn policy_errors(policy: &Value) -> Vec<String> {
    let Value::Object(p) = policy else {
        return vec![format!(
            "the policy must be a JSON object, got {}",
            py_type_name(policy)
        )];
    };
    let mut errors = Vec::new();
    for key in sorted_unknown(p.keys(), c::_TOP_KEYS) {
        errors.push(format!("unknown key {}", py_repr_str(key)));
    }
    if let Some(v) = p.get("schema_version") {
        let one = py_int(v).is_some_and(|(neg, d)| !neg && d == "1");
        if !is_py_int(v) || !one {
            errors.push(format!("schema_version must be {}", c::SCHEMA_VERSION));
        }
    }
    if p.get("human_approval").is_some_and(|v| !v.is_boolean()) {
        errors.push("human_approval must be a boolean".to_owned());
    }
    let empty = Value::Object(Map::new());
    match p.get("gates").unwrap_or(&empty) {
        Value::Object(gates) => {
            for gate in sorted_unknown(gates.keys(), c::GATE_IDS) {
                errors.push(format!("unknown gate {} in gates", py_repr_str(gate)));
            }
            for gate in c::GATE_IDS {
                let Some(body) = gates.get(*gate) else {
                    continue;
                };
                let Value::Object(body) = body else {
                    errors.push(format!("gates.{gate} must be an object"));
                    continue;
                };
                let known = gate_keys(gate);
                for key in sorted_unknown(body.keys(), &known) {
                    errors.push(format!("unknown key {} in gates.{gate}", py_repr_str(key)));
                }
                for key in ["human", "require_ci", "requires_pr_approved"] {
                    if known.contains(&key) && body.get(key).is_some_and(|v| !v.is_boolean()) {
                        errors.push(format!("gates.{gate}.{key} must be a boolean"));
                    }
                }
                if known.contains(&"require") {
                    if let Some(v) = body.get("require") {
                        string_list(
                            v,
                            &format!("gates.{gate}.require"),
                            &mut errors,
                            Some(c::REQUIRE_VALUES),
                            false,
                        );
                    }
                }
                if known.contains(&"required_flows") {
                    if let Some(v) = body.get("required_flows") {
                        string_list(
                            v,
                            &format!("gates.{gate}.required_flows"),
                            &mut errors,
                            None,
                            true,
                        );
                    }
                }
            }
        }
        _ => errors.push("gates must be an object".to_owned()),
    }
    match p.get("pr_review").unwrap_or(&empty) {
        Value::Object(pr) => {
            for key in sorted_unknown(pr.keys(), c::_PR_REVIEW_KEYS) {
                errors.push(format!("unknown key {} in pr_review", py_repr_str(key)));
            }
            if pr.get("enabled").is_some_and(|v| !v.is_boolean()) {
                errors.push("pr_review.enabled must be a boolean".to_owned());
            }
            if let Some(v) = pr.get("reopen_on") {
                string_list(
                    v,
                    "pr_review.reopen_on",
                    &mut errors,
                    Some(c::REOPEN_CAUSES),
                    false,
                );
            }
        }
        _ => errors.push("pr_review must be an object".to_owned()),
    }
    errors
}

/// `validate_policy(policy)` (line 198): `InvalidGatePolicyError` unless `policy` is valid.
pub fn validate_policy(policy: &Value) -> R<()> {
    let errors = policy_errors(policy);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(WorkflowError::invalid_gate_policy(errors))
    }
}

/// `resolve_policy(policy)` (line 205): the resolved (flat) form of a valid raw policy; raises
/// `InvalidGatePolicyError` first.
pub fn resolve_policy(policy: &Value) -> R<Value> {
    validate_policy(policy)?;
    let p = policy.as_object().expect("a valid policy is a dict");
    let empty = Map::new();
    let master = p.get("human_approval").is_some_and(py_truthy);
    let gates = p.get("gates").and_then(Value::as_object).unwrap_or(&empty);
    let defaults = default_policy();
    let mut resolved = Map::new();
    for gate in c::GATE_IDS {
        let body = gates
            .get(*gate)
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let default = &defaults["gates"][*gate];
        let mut entry = Map::new();
        entry.insert(
            "human".to_owned(),
            Value::Bool(body.get("human").map_or(master, py_truthy)),
        );
        let mut keys: Vec<&str> = gate_keys(gate)
            .into_iter()
            .filter(|k| *k != "human")
            .collect();
        keys.sort_unstable();
        for key in keys {
            let value = body.get(key).unwrap_or(&default[key]);
            let value = match value {
                Value::Array(items) => Value::Array(py_sorted(items)?),
                other => other.clone(),
            };
            entry.insert(key.to_owned(), value);
        }
        resolved.insert((*gate).to_owned(), Value::Object(entry));
    }
    let pr = p
        .get("pr_review")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let enabled = pr
        .get("enabled")
        .cloned()
        .unwrap_or_else(|| defaults["pr_review"]["enabled"].clone());
    let reopen_on = pr
        .get("reopen_on")
        .unwrap_or(&defaults["pr_review"]["reopen_on"]);
    let reopen_on = py_sorted(reopen_on.as_array().expect("a valid reopen_on is a list"))?;
    let mut section = Map::new();
    section.insert("enabled".to_owned(), enabled);
    section.insert("reopen_on".to_owned(), Value::Array(reopen_on));
    resolved.insert("pr_review".to_owned(), Value::Object(section));
    Ok(Value::Object(resolved))
}

/// `resolved_errors(resolved)` (line 235): the shape errors of a resolved (flat) policy.
///
/// The last loop iterates `expected & set(resolved)`, a str set: Python's order follows the
/// hash seed, this one is the order of `resolved`'s keys (DIV-HASH-SEED-ORDER; only visible
/// when two sections hold unknown keys).
pub fn resolved_errors(resolved: &Value) -> Vec<String> {
    let Value::Object(r) = resolved else {
        return vec!["the resolved policy must be an object".to_owned()];
    };
    let mut expected: Vec<&str> = c::GATE_IDS.to_vec();
    expected.push("pr_review");
    let mut errors: Vec<String> = sorted_symmetric(r, &expected)
        .into_iter()
        .map(|k| {
            format!(
                "resolved policy key {} is unexpected or missing",
                py_repr_str(&k)
            )
        })
        .collect();
    let all = fields();
    for (section, key, kind) in &all {
        let Some(Value::Object(entry)) = r.get(*section) else {
            errors.push(format!("resolved {section}.{key} is missing"));
            continue;
        };
        let Some(value) = entry.get(*key) else {
            errors.push(format!("resolved {section}.{key} is missing"));
            continue;
        };
        if *kind == Kind::Bool && !value.is_boolean() {
            errors.push(format!("resolved {section}.{key} must be a boolean"));
        }
        if *kind == Kind::Set {
            let ok = match value {
                Value::Array(items) => {
                    let texts: Option<Vec<&str>> = items.iter().map(Value::as_str).collect();
                    texts.is_some_and(|t| t.windows(2).all(|w| w[0] < w[1]))
                }
                _ => false,
            };
            if !ok {
                errors.push(format!(
                    "resolved {section}.{key} must be a sorted, duplicate-free string list"
                ));
            }
        }
    }
    for (section, entry) in r {
        if !expected.contains(&section.as_str()) {
            continue;
        }
        let allowed: Vec<&str> = all
            .iter()
            .filter(|(s, _, _)| s == section)
            .map(|(_, k, _)| *k)
            .collect();
        if let Value::Object(entry) = entry {
            for key in sorted_unknown(entry.keys(), &allowed) {
                errors.push(format!(
                    "resolved {section} has unknown key {}",
                    py_repr_str(key)
                ));
            }
        }
    }
    errors
}

/// `canonical_bytes(value)` (line 263): `json.dumps(value, sort_keys=True,
/// separators=(",", ":"), ensure_ascii=False)` as UTF-8. Nesting deeper than the writer's
/// limit is refused (DIV-NESTING).
pub fn canonical_bytes(value: &Value) -> R<Vec<u8>> {
    compact_sorted_bytes(value).map_err(|e| crate::errors::WorkflowError::from_json_error(&e))
}

/// `policy_digest(policy)` (line 267): the sha256 of the canonical bytes.
pub fn policy_digest(policy: &Value) -> R<String> {
    Ok(sha256_hex(&canonical_bytes(policy)?))
}

// ---------------------------------------------------------------------------------------------
// stricter / looser
// ---------------------------------------------------------------------------------------------

/// `_field_stricter(kind, a, b)` (line 278).
pub fn field_stricter(kind: Kind, a: &Value, b: &Value) -> R<Value> {
    match kind {
        Kind::Bool => Ok(Value::Bool(py_truthy(a) || py_truthy(b))),
        Kind::Set => {
            let sa = frozenset_of(a)?;
            let sb = frozenset_of(b)?;
            Ok(Value::Array(py_sorted(&sa.union(&sb).order())?))
        }
    }
}

/// `_field_looser(kind, before, after)` (line 284).
fn field_looser(kind: Kind, before: &Value, after: &Value) -> R<bool> {
    match kind {
        Kind::Bool => Ok(py_truthy(before) && !py_truthy(after)),
        Kind::Set => {
            let sb = frozenset_of(before)?;
            let sa = frozenset_of(after)?;
            Ok(!sb.difference(&sa).is_empty())
        }
    }
}

fn leaf<'a>(policy: &'a Value, section: &str, key: &str) -> R<&'a Value> {
    py_subscript(py_subscript(policy, section)?, key)
}

/// `stricter(a, b)` (line 291): the field-wise stricter of two resolved policies.
pub fn stricter(a: &Value, b: &Value) -> R<Value> {
    let mut result = Map::new();
    for (section, key, kind) in fields() {
        let x = leaf(a, section, key)?;
        let y = leaf(b, section, key)?;
        let value = field_stricter(kind, x, y)?;
        result
            .entry(section.to_owned())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .expect("a section is a dict")
            .insert(key.to_owned(), value);
    }
    Ok(Value::Object(result))
}

/// `loosened_fields(before, after)` (line 299): where resolved `after` is looser.
pub fn loosened_fields(before: &Value, after: &Value) -> R<Vec<String>> {
    let mut out = Vec::new();
    for (section, key, kind) in fields() {
        let b = leaf(before, section, key)?;
        let a = leaf(after, section, key)?;
        if field_looser(kind, b, a)? {
            out.push(format!("{section}.{key}"));
        }
    }
    Ok(out)
}

/// `tightened_fields(before, after)` (line 307): where resolved `after` is stricter.
pub fn tightened_fields(before: &Value, after: &Value) -> R<Vec<String>> {
    let mut out = Vec::new();
    for (section, key, kind) in fields() {
        let a = leaf(after, section, key)?;
        let b = leaf(before, section, key)?;
        if field_looser(kind, a, b)? {
            out.push(format!("{section}.{key}"));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// the confirmation
// ---------------------------------------------------------------------------------------------

/// `value[:n]` of a decoded JSON value: a str's first `n` characters, a list's first `n`
/// elements; a dict is `KeyError: slice(None, n, None)` (a slice is hashable since 3.12) and
/// any other value is not subscriptable.
pub fn py_prefix(value: &Value, n: usize) -> R<Value> {
    match value {
        Value::String(s) => Ok(Value::String(s.chars().take(n).collect())),
        Value::Array(a) => Ok(Value::Array(a.iter().take(n).cloned().collect())),
        Value::Object(_) => Err(builtin("KeyError", format!("slice(None, {n}, None)"))),
        other => Err(builtin(
            "TypeError",
            format!("'{}' object is not subscriptable", py_type_name(other)),
        )),
    }
}

fn digest_chars() -> usize {
    usize::try_from(c::CONFIRMATION_DIGEST_CHARS).expect("a small positive constant")
}

/// `validate_gate_policy_confirmation(text, digest)` (line 318): the text must contain the
/// literal `gate_policy` and the first 12 characters of the digest, else
/// `GatePolicyConfirmationRejectedError`.
pub fn validate_gate_policy_confirmation(text: &Value, digest: &Value) -> R<()> {
    let reject = |m: String| WorkflowError::new("GatePolicyConfirmationRejectedError", m);
    let literal = py_repr_str(c::CONFIRMATION_LITERAL);
    let text = match text {
        Value::String(t) if !py_strip(t).is_empty() => t,
        _ => {
            let prefix = py_prefix(digest, digest_chars())?;
            return Err(reject(format!(
                "the confirmation is empty -- it must name {literal} and the digest prefix {}",
                py_repr_value(&prefix)
            )));
        }
    };
    if !text.contains(c::CONFIRMATION_LITERAL) {
        return Err(reject(format!(
            "the confirmation does not contain the literal {literal}: {}",
            py_repr_str(text)
        )));
    }
    match py_prefix(digest, digest_chars())? {
        Value::String(prefix) if text.contains(prefix.as_str()) => Ok(()),
        Value::String(prefix) => Err(reject(format!(
            "the confirmation does not contain the digest prefix {}: {}",
            py_repr_str(&prefix),
            py_repr_str(text)
        ))),
        other => Err(builtin(
            "TypeError",
            format!(
                "'in <string>' requires string as left operand, not {}",
                py_type_name(&other)
            ),
        )),
    }
}

// ---------------------------------------------------------------------------------------------
// record validators
// ---------------------------------------------------------------------------------------------

/// `adoption_record_errors(record)` (line 341): shape and self-consistency of a
/// `gate_policy_adoption` record.
pub fn adoption_record_errors(record: &Value) -> R<Vec<String>> {
    let Value::Object(r) = record else {
        return Ok(vec!["gate_policy_adoption must be an object".to_owned()]);
    };
    let required = ["sha256", "adopted_at", "confirmation", "policy", "history"];
    let mut errors: Vec<String> = sorted_symmetric(r, &required)
        .into_iter()
        .filter(|k| k != "lowered")
        .map(|k| {
            format!(
                "gate_policy_adoption key {} is unexpected or missing",
                py_repr_str(&k)
            )
        })
        .collect();
    if !errors.is_empty() {
        return Ok(errors);
    }
    if !r["sha256"].as_str().is_some_and(hex64_full) {
        errors.push("gate_policy_adoption.sha256 must be 64 lowercase hex characters".to_owned());
    }
    if !r["adopted_at"].as_str().is_some_and(|s| !s.is_empty()) {
        errors.push("gate_policy_adoption.adopted_at must be a non-empty string".to_owned());
    }
    if !r["confirmation"].is_string() {
        errors.push("gate_policy_adoption.confirmation must be a string".to_owned());
    }
    let history_ok = match &r["history"] {
        Value::Array(items) => items.iter().all(|h| h.as_str().is_some_and(hex64_full)),
        _ => false,
    };
    if !history_ok {
        errors.push("gate_policy_adoption.history must be a list of 64-hex digests".to_owned());
    }
    let names = field_names();
    let lowered_ok = match r.get("lowered") {
        None => true,
        Some(Value::Array(items)) => {
            let indexes: Option<Vec<usize>> = items
                .iter()
                .map(|f| f.as_str().and_then(|s| names.iter().position(|n| n == s)))
                .collect();
            indexes.is_some_and(|ix| ix.windows(2).all(|w| w[0] < w[1]))
        }
        Some(_) => false,
    };
    if !lowered_ok {
        errors.push(format!(
            "gate_policy_adoption.lowered must be distinct fields among {}, in that order",
            py_repr_list(&names)
        ));
    }
    let problems = policy_errors(&r["policy"]);
    if !problems.is_empty() {
        errors.extend(
            problems
                .into_iter()
                .map(|p| format!("gate_policy_adoption.policy: {p}")),
        );
        return Ok(errors);
    }
    if !errors.is_empty() {
        return Ok(errors);
    }
    let digest = policy_digest(&r["policy"])?;
    let sha = r["sha256"].as_str().expect("checked above");
    if sha != digest {
        errors.push(format!(
            "gate_policy_adoption.sha256 {} is not the digest of its policy ({})",
            &sha[..12],
            &digest[..12]
        ));
        return Ok(errors);
    }
    match validate_gate_policy_confirmation(&r["confirmation"], &Value::String(digest)) {
        Ok(()) => {}
        Err(e) if e.class() == "GatePolicyConfirmationRejectedError" => {
            errors.push(format!(
                "gate_policy_adoption.confirmation: {}",
                e.message()
            ));
        }
        Err(e) => return Err(e),
    }
    Ok(errors)
}

/// `floor_record_errors(record)` (line 391): shape and self-consistency of a
/// `gate_policy_floor` record.
pub fn floor_record_errors(record: &Value) -> R<Vec<String>> {
    let Value::Object(r) = record else {
        return Ok(vec!["gate_policy_floor must be an object".to_owned()]);
    };
    let required = ["policy", "digest", "recorded_at", "observed"];
    let mut errors: Vec<String> = sorted_symmetric(r, &required)
        .into_iter()
        .map(|k| {
            format!(
                "gate_policy_floor key {} is unexpected or missing",
                py_repr_str(&k)
            )
        })
        .collect();
    if !errors.is_empty() {
        return Ok(errors);
    }
    if !r["recorded_at"].as_str().is_some_and(|s| !s.is_empty()) {
        errors.push("gate_policy_floor.recorded_at must be a non-empty string".to_owned());
    }
    let observed_ok = match &r["observed"] {
        Value::Array(items) => items.iter().all(Value::is_string),
        _ => false,
    };
    if !observed_ok {
        errors.push("gate_policy_floor.observed must be a list of digests".to_owned());
    }
    let problems = resolved_errors(&r["policy"]);
    if !problems.is_empty() {
        errors.extend(
            problems
                .into_iter()
                .map(|p| format!("gate_policy_floor.policy: {p}")),
        );
        return Ok(errors);
    }
    let digest = Value::String(policy_digest(&r["policy"])?);
    if !py_eq(&r["digest"], &digest) {
        errors.push("gate_policy_floor.digest is not the digest of its policy".to_owned());
    }
    Ok(errors)
}

// ---------------------------------------------------------------------------------------------
// the byte parsers of a state blob and of a policy file
// ---------------------------------------------------------------------------------------------

/// A value the reader refuses and Python reads (a float, a lone surrogate escape, nesting past
/// the reader's depth): outside the parity domain (DIV-FLOAT, DIV-LONE-SURROGATE, DIV-NESTING),
/// refused as a `ValueError` with the reader's text.
fn out_of_domain(e: &LoadsError) -> WorkflowError {
    WorkflowError::from_loads_error(e)
}

/// `_parse_gp(raw)` (line 484): `(adoption, floor)` of a state blob; `(None, None)` when it
/// does not mention `gate_policy_`, is not UTF-8, not JSON or not an object.
pub fn parse_gp(raw: &[u8]) -> R<(Value, Value)> {
    let none = || Ok((Value::Null, Value::Null));
    if !raw.windows(12).any(|w| w == b"gate_policy_") {
        return none();
    }
    let Ok(text) = decode_utf8_strict(raw) else {
        return none();
    };
    let state = match loads(&text) {
        Ok(v) => v,
        Err(LoadsError::Decode(_) | LoadsError::Value(_)) => return none(),
        Err(e) => return Err(out_of_domain(&e)),
    };
    let Value::Object(s) = state else {
        return none();
    };
    Ok((
        s.get(c::ADOPTION_KEY).cloned().unwrap_or(Value::Null),
        s.get(c::FLOOR_KEY).cloned().unwrap_or(Value::Null),
    ))
}

fn file_report(
    valid: bool,
    errors: Vec<String>,
    sha256: Option<String>,
    policy: Value,
    resolved: Value,
) -> Value {
    let mut m = Map::new();
    m.insert("present".to_owned(), Value::Bool(true));
    m.insert("valid".to_owned(), Value::Bool(valid));
    m.insert(
        "errors".to_owned(),
        Value::Array(errors.into_iter().map(Value::String).collect()),
    );
    m.insert(
        "sha256".to_owned(),
        sha256.map_or(Value::Null, Value::String),
    );
    m.insert("policy".to_owned(), policy);
    m.insert("resolved".to_owned(), resolved);
    Value::Object(m)
}

/// `_parse_policy_bytes(raw)` (line 916): `{present, valid, errors, sha256, policy, resolved}`
/// of the bytes of a `GATE_POLICY.json`.
pub fn parse_policy_bytes(raw: &[u8]) -> R<Value> {
    let invalid_json = |message: String| {
        file_report(
            false,
            vec![format!("{} is not valid JSON: {message}", c::POLICY_PATH)],
            Some(sha256_hex(raw)),
            Value::Null,
            Value::Null,
        )
    };
    let text = match decode_utf8_strict(raw) {
        Ok(t) => t,
        Err(e) => return Ok(invalid_json(e.to_string())),
    };
    let policy = match loads(&text) {
        Ok(v) => v,
        Err(LoadsError::Decode(m) | LoadsError::Value(m)) => return Ok(invalid_json(m)),
        Err(e) => return Err(out_of_domain(&e)),
    };
    let errors = policy_errors(&policy);
    if !errors.is_empty() {
        let sha = match policy {
            Value::Object(_) | Value::Array(_) => policy_digest(&policy)?,
            _ => sha256_hex(raw),
        };
        return Ok(file_report(
            false,
            errors,
            Some(sha),
            Value::Null,
            Value::Null,
        ));
    }
    let sha = policy_digest(&policy)?;
    let resolved = resolve_policy(&policy)?;
    Ok(file_report(true, Vec::new(), Some(sha), policy, resolved))
}

// ---------------------------------------------------------------------------------------------
// the resolved-form helpers and the adoption's lowering
// ---------------------------------------------------------------------------------------------

/// `_adopted_resolved(adoption)` (line 595): the resolved form of an adoption record's policy,
/// or `None` when the record is absent or its policy unusable.
pub fn adopted_resolved(adoption: &Value) -> R<Option<Value>> {
    let Value::Object(a) = adoption else {
        return Ok(None);
    };
    let policy = a.get("policy").unwrap_or(&Value::Null);
    if !policy_errors(policy).is_empty() {
        return Ok(None);
    }
    resolve_policy(policy).map(Some)
}

/// `_floor_resolved(floor)` (line 603): the floor record's resolved policy when its shape is
/// valid, else `None`.
pub fn floor_resolved(floor: &Value) -> Option<Value> {
    let Value::Object(f) = floor else {
        return None;
    };
    let policy = f.get("policy").unwrap_or(&Value::Null);
    resolved_errors(policy).is_empty().then(|| policy.clone())
}

/// `_base_resolved(adoption)` (line 609): the adopted policy's resolved form, else the default.
pub fn base_resolved(adoption: &Value) -> R<Value> {
    Ok(adopted_resolved(adoption)?.unwrap_or_else(default_resolved))
}

/// `_effective_floor_of(adoption, floor)` (line 613): the recorded floor, else the adopted
/// policy's resolved form, else the default.
pub fn effective_floor_of(adoption: &Value, floor: &Value) -> R<Value> {
    match floor_resolved(floor) {
        Some(f) => Ok(f),
        None => base_resolved(adoption),
    }
}

/// `adoption_lowering(adoption_before, floor_before, policy)` (line 832): the fields adopting
/// raw `policy` lowers against the stricter of the previous adoption (or the default) and the
/// recorded floor. Raises `InvalidGatePolicyError` for an invalid `policy`.
pub fn adoption_lowering(
    adoption_before: &Value,
    floor_before: &Value,
    policy: &Value,
) -> R<Vec<String>> {
    let base = base_resolved(adoption_before)?;
    let floor = floor_resolved(floor_before).unwrap_or_else(|| base.clone());
    let before = stricter(&base, &floor)?;
    loosened_fields(&before, &resolve_policy(policy)?)
}

/// `adoption_merge_notice(cause)` (line 758): the wording `verify`, the adoption preview and
/// `/adopt-gate-policy` share for an `adoption_merge_cause`.
pub fn adoption_merge_notice(cause: &Value) -> R<String> {
    let sha = py_str_value(&py_prefix(py_subscript(cause, "sha256")?, 12)?);
    let commit = py_str_value(&py_prefix(py_subscript(cause, "commit")?, 12)?);
    Ok(format!(
        "the adoption {sha} reached this line through merge commit {commit}, which does not \
         record it on this line, so older versions of {} on this line still count and the \
         gates can read stricter than adopted; merge an adoption with a squash, or run \
         /adopt-gate-policy again on a branch and merge that branch with a squash",
        c::POLICY_PATH
    ))
}

// ---------------------------------------------------------------------------------------------
// the native seams
// ---------------------------------------------------------------------------------------------

/// The native `workflow_gate_policy` behind the two seams: the three record validators
/// `validate_state` calls, `gate_mode`, `reviewer_family` and (slice GP-2) `effective_policy`, which
/// reads the repository through the caller's git runner with a fresh [`GpCache`] per call (the
/// Python's process-wide caches are content-addressed, so a fresh one answers the same).
#[derive(Clone, Copy)]
pub struct GatePolicy<'g> {
    pub git: &'g dyn GitRunner,
}

impl<'g> GatePolicy<'g> {
    pub fn new(git: &'g dyn GitRunner) -> Self {
        GatePolicy { git }
    }
}

impl GatePolicyChecks for GatePolicy<'_> {
    fn gate_evidence_errors(&self, evidence: &Value) -> R<Vec<String>> {
        Ok(crate::gate_policy_evidence::gate_evidence_errors(evidence))
    }
    fn adoption_record_errors(&self, record: &Value) -> R<Vec<String>> {
        adoption_record_errors(record)
    }
    fn floor_record_errors(&self, record: &Value) -> R<Vec<String>> {
        floor_record_errors(record)
    }
}

impl ReviewGatePolicy for GatePolicy<'_> {
    /// `effective_policy(repo_root, state)` (line 989), slice GP-2.
    fn effective_policy(&self, repo_root: &Path, state: &Value) -> R<Value> {
        let cache = GpCache::new();
        hist::effective_policy(Gp::new(self.git, &cache), repo_root, state, false)
            .map_err(hist::into_workflow_error)
    }

    fn gate_mode(&self, effective: &Value, gate_id: &str, governing_version: &Value) -> R<String> {
        crate::gate_policy_evidence::gate_mode(
            effective,
            &Value::String(gate_id.to_owned()),
            governing_version,
        )
    }

    fn reviewer_family(&self, value: &Value) -> R<Option<String>> {
        Ok(crate::gate_policy_evidence::reviewer_family(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_default_resolves_to_python_s_form() {
        assert_eq!(
            default_resolved(),
            json!({
                "plan_approval": {"human": false, "require": ["distinct_reviewer_models"]},
                "technical_approval": {"human": false, "require": ["distinct_reviewer_models"]},
                "acceptance": {"human": false, "require_ci": true, "required_flows": [],
                               "requires_pr_approved": false},
                "pr_review": {"enabled": true, "reopen_on": ["changes_requested", "checks_failed"]},
            })
        );
        let resolved = default_resolved();
        let keys: Vec<&String> = resolved["acceptance"].as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "human",
                "require_ci",
                "required_flows",
                "requires_pr_approved"
            ]
        );
        assert!(all_human_resolved()["acceptance"]["human"]
            .as_bool()
            .unwrap());
    }

    #[test]
    fn the_flow_id_and_digest_regexes_follow_re_match() {
        assert!(flow_id_matches("a"));
        assert!(flow_id_matches("a\n"));
        assert!(!flow_id_matches("a\n\n"));
        assert!(!flow_id_matches(""));
        assert!(!flow_id_matches("\n"));
        assert!(flow_id_matches(&"a".repeat(64)));
        assert!(!flow_id_matches(&"a".repeat(65)));
        assert!(!flow_id_matches("_a"));
        assert!(!flow_id_matches("A"));
        let hex = "0".repeat(64);
        assert!(hex64_full(&hex));
        assert!(!hex64_full(&format!("{hex}\n")));
        assert!(sha256_re_matches(&format!("{hex}\n")));
    }

    #[test]
    fn resolved_errors_iterate_sections_in_document_order() {
        // DIV-HASH-SEED-ORDER: two sections with unknown keys report in `resolved`'s key order.
        let mut r = default_resolved();
        r["pr_review"]["x"] = json!(1);
        r["plan_approval"]["y"] = json!(1);
        let errors = resolved_errors(&r);
        assert_eq!(
            errors,
            [
                "resolved plan_approval has unknown key 'y'",
                "resolved pr_review has unknown key 'x'"
            ]
        );
    }

    #[test]
    fn the_exception_constructors_keep_their_attributes() {
        let e = WorkflowError::invalid_gate_policy(vec!["a".into(), "b".into()]);
        assert_eq!(e.frame_text(), "InvalidGatePolicyError: a; b");
        assert!(e.is_a("GatePolicyError"));
        let e = WorkflowError::gate_policy_fields_changed(&[
            ("gate_policy_floor".into(), "abc".into(), "why".into()),
            (
                "gate_policy_adoption".into(),
                "def".into(),
                "because".into(),
            ),
        ]);
        assert_eq!(
            e.message(),
            "gate_policy_floor at abc: why; gate_policy_adoption at def: because"
        );
        assert!(e.attr("failures").is_some());
    }

    #[test]
    fn the_native_seam_answers_gate_mode_and_runs_effective_policy_through_its_runner() {
        use crate::git::{FakeGit, GitOutput};
        let effective = json!({"policy": {"plan_approval": {"human": false}}});
        let fake = FakeGit::new();
        assert_eq!(
            GatePolicy::new(&fake)
                .gate_mode(&effective, "plan_approval", &json!("2.2"))
                .unwrap(),
            "automatic"
        );
        // No HEAD: every `head_commit` answers 1, so the default applies.
        for _ in 0..4 {
            fake.push(Ok(GitOutput::failed(1, b"")));
        }
        let dir = crate::testdir::TestDir::new("gp2-seam");
        let report = GatePolicy::new(&fake)
            .effective_policy(&dir, &Value::Null)
            .unwrap();
        assert_eq!(report["source"], json!("default"));
        assert_eq!(report["policy"], default_resolved());
        let calls = fake.calls();
        assert_eq!(calls.len(), 4);
        assert!(calls.iter().all(|c| c.args
            == ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]
            && c.cwd.as_deref() == Some(&*dir)));
    }
}
