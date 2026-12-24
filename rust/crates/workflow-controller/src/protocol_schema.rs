//! Validate protocol documents against the supported schema subset.

use crate::value::{self, Value};
use std::fmt;
use std::sync::LazyLock;
use workflow_core::pyfmt::py_repr_str;

/// The policy applied to each published enum in source order.
pub const ENUM_RULES: &[(&str, &str)] = &[
    (
        "#/$defs/envelope/properties/protocol/properties/name",
        "identity",
    ),
    ("#/$defs/error/properties/code", "blocked"),
    ("#/$defs/worker/properties/role", "blocked"),
    ("#/$defs/action/properties/id", "blocked"),
    ("#/$defs/action/properties/allowed_results/items", "ignored"),
    ("#/$defs/nullable_action/properties/id", "blocked"),
    (
        "#/$defs/nullable_action/properties/allowed_results/items",
        "ignored",
    ),
    ("#/$defs/policy/properties/gate", "ignored"),
    ("#/$defs/policy/properties/mode", "ignored"),
    ("#/$defs/forge/properties/source", "ignored"),
    ("#/$defs/decision/properties/disposition", "blocked"),
    ("#/$defs/decision/properties/satisfied_by", "advisory"),
    (
        "#/$defs/inputs/properties/functional_evidence/properties/status",
        "ignored",
    ),
    (
        "#/$defs/results/properties/verify/properties/checks/items/properties/id",
        "advisory",
    ),
    (
        "#/$defs/results/properties/verify/properties/checks/items/properties/status",
        "advisory",
    ),
    (
        "#/$defs/results/properties/resolve-artifact/properties/kind",
        "ignored",
    ),
    (
        "#/$defs/results/properties/reconcile/properties/class",
        "blocked",
    ),
    (
        "#/$defs/results/properties/record-external-result/properties/stage",
        "blocked",
    ),
    (
        "#/$defs/results/properties/record-external-result/properties/verdict",
        "ignored",
    ),
    (
        "#/$defs/results/properties/record-external-result/properties/slot",
        "ignored",
    ),
];

/// Return enum locations that accept new values.
pub fn open_enums() -> Vec<&'static str> {
    ENUM_RULES
        .iter()
        .filter_map(|(p, r)| (*r != "identity").then_some(*p))
        .collect()
}

/// Whether the enum at `pointer` accepts new values.
fn is_open_enum(pointer: &str) -> bool {
    ENUM_RULES
        .iter()
        .any(|(p, rule)| *p == pointer && *rule != "identity")
}

/// Return the enum locations that were open before policy rules were introduced.
pub fn previously_open_enums() -> Vec<&'static str> {
    vec![
        "#/$defs/error/properties/code",
        "#/$defs/action/properties/id",
        "#/$defs/nullable_action/properties/id",
        "#/$defs/decision/properties/disposition",
        "#/$defs/decision/properties/satisfied_by",
        "#/$defs/worker/properties/role",
        "#/$defs/results/properties/verify/properties/checks/items/properties/id",
    ]
}

/// An unusable schema.
#[derive(Debug, Clone)]
pub struct SchemaError(pub String);

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SchemaError {}

/// A document value that does not match the schema.
#[derive(Debug, Clone)]
pub struct SchemaViolation {
    /// The path of the failing value.
    pub path: String,
    /// The reason the value failed.
    pub problem: String,
}

impl fmt::Display for SchemaViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.problem)
    }
}

impl std::error::Error for SchemaViolation {}

/// An error encountered while validating a document.
#[derive(Debug)]
pub enum ValidationError {
    /// The schema cannot be used.
    Schema(SchemaError),
    /// The document does not conform.
    Violation(SchemaViolation),
    /// Python's value representation failed.
    Value(workflow_core::errors::WorkflowError),
}

impl From<SchemaError> for ValidationError {
    fn from(e: SchemaError) -> Self {
        Self::Schema(e)
    }
}
impl From<workflow_core::errors::WorkflowError> for ValidationError {
    fn from(e: workflow_core::errors::WorkflowError) -> Self {
        Self::Value(e)
    }
}

/// A checked schema that returns a schema error for reference cycles or depth over 1000 instead of Python's recursion error.
#[derive(Debug)]
pub struct Schema {
    root: Value,
}

impl Schema {
    /// Check and retain a schema document.
    pub fn new(document: Value) -> Result<Schema, SchemaError> {
        if !matches!(document, Value::Dict(_)) {
            return Err(SchemaError("the schema is not a JSON object".into()));
        }
        let schema = Schema { root: document };
        schema.check_schema(&schema.root, "#")?;
        Ok(schema)
    }

    fn check_schema(&self, node: &Value, pointer: &str) -> Result<(), SchemaError> {
        let Value::Dict(entries) = node else {
            return Err(SchemaError(format!(
                "{pointer}: a schema must be an object"
            )));
        };
        for (key, _) in entries {
            if ![
                "type",
                "required",
                "properties",
                "items",
                "$ref",
                "$defs",
                "enum",
                "additionalProperties",
                "$schema",
                "$id",
                "title",
                "description",
            ]
            .contains(&key.as_str())
            {
                return Err(SchemaError(format!(
                    "{pointer}: the keyword {} is outside the supported subset",
                    py_repr_str(key)
                )));
            }
        }
        if let Some(kinds) = node.get("type").filter(|v| !matches!(v, Value::None)) {
            for kind in iterable(kinds, pointer, "type")? {
                let Value::Str(name) = &kind else {
                    if matches!(kind, Value::List(_) | Value::Dict(_)) {
                        return Err(SchemaError(format!("{pointer}: type entry is unhashable")));
                    }
                    let repr = kind.py_repr().map_err(|e| SchemaError(e.to_string()))?;
                    return Err(SchemaError(format!("{pointer}: unknown type {repr}")));
                };
                if ![
                    "object", "array", "string", "boolean", "integer", "number", "null",
                ]
                .contains(&name.as_str())
                {
                    return Err(SchemaError(format!(
                        "{pointer}: unknown type {}",
                        py_repr_str(name)
                    )));
                }
            }
        }
        if let Some(reference) = node.get("$ref") {
            self.resolve(reference, pointer)?;
        }
        for key in ["$defs", "properties"] {
            if let Some(children) = node.get(key) {
                let Value::Dict(children) = children else {
                    return Err(SchemaError(format!("{pointer}: {key} must be an object")));
                };
                for (name, child) in children {
                    self.check_schema(child, &format!("{pointer}/{key}/{name}"))?;
                }
            }
        }
        if let Some(items) = node.get("items") {
            self.check_schema(items, &format!("{pointer}/items"))?;
        }
        match node.get("additionalProperties") {
            Some(extra @ Value::Dict(_)) => {
                self.check_schema(extra, &format!("{pointer}/additionalProperties"))?
            }
            Some(Value::None | Value::Bool(_)) | None => (),
            Some(_) => {
                return Err(SchemaError(format!(
                    "{pointer}: additionalProperties is neither a schema nor a boolean"
                )))
            }
        }
        Ok(())
    }

    fn resolve(&self, reference: &Value, pointer: &str) -> Result<&Value, SchemaError> {
        let Value::Str(reference) = reference else {
            return Err(SchemaError(format!(
                "{pointer}: $ref {} is not a local reference",
                reference
                    .py_repr()
                    .map_err(|e| SchemaError(e.to_string()))?
            )));
        };
        if !reference.starts_with('#') {
            return Err(SchemaError(format!(
                "{pointer}: $ref {} is not a local reference",
                py_repr_str(reference)
            )));
        }
        let mut node = &self.root;
        for part in reference[1..].split('/').filter(|p| !p.is_empty()) {
            node = node.get(part).ok_or_else(|| {
                SchemaError(format!(
                    "{pointer}: $ref {} does not resolve",
                    py_repr_str(reference)
                ))
            })?;
        }
        if !matches!(node, Value::Dict(_)) {
            return Err(SchemaError(format!(
                "{pointer}: $ref {} does not name a schema",
                py_repr_str(reference)
            )));
        }
        Ok(node)
    }

    /// Return the enum at a local schema pointer.
    pub fn enum_at(&self, pointer: &str) -> Result<Vec<Value>, SchemaError> {
        let node = self.resolve(&Value::Str(pointer.into()), "#")?;
        let value = node
            .get("enum")
            .ok_or_else(|| SchemaError(format!("{pointer}: no enum")))?;
        iterable(value, pointer, "enum")
    }

    /// Validate an envelope against the root schema.
    pub fn validate_envelope(&self, document: &Value) -> Result<(), ValidationError> {
        self.validate(document, &self.root, "#", "$", &mut Vec::new())
    }

    /// Validate an operation result against its schema.
    pub fn validate_result(&self, operation: &str, result: &Value) -> Result<(), ValidationError> {
        let pointer = format!("#/$defs/results/properties/{operation}");
        let node = self
            .resolve(&Value::Str(pointer.clone()), "#")
            .map_err(|_| {
                violation(
                    "$.operation",
                    format!("the schema has no result for {}", py_repr_str(operation)),
                )
            })?;
        self.validate(result, node, &pointer, "$.result", &mut Vec::new())
    }

    fn validate(
        &self,
        value: &Value,
        node: &Value,
        pointer: &str,
        path: &str,
        refs: &mut Vec<String>,
    ) -> Result<(), ValidationError> {
        let mut chain = vec![(node, pointer.to_owned())];
        while let Some((current, current_pointer)) = chain.last() {
            let Some(reference) = current.get("$ref") else {
                break;
            };
            let resolved = self.resolve(reference, current_pointer)?;
            let Value::Str(reference) = reference else {
                return Err(SchemaError("invalid reference".into()).into());
            };
            if refs.len() >= 1000 || refs.contains(reference) {
                return Err(SchemaError(
                    "$ref recursion exceeds the depth limit of 1000 (Python raises RecursionError)"
                        .into(),
                )
                .into());
            }
            refs.push(reference.clone());
            chain.push((resolved, reference.clone()));
        }
        for (current, current_pointer) in chain.into_iter().rev() {
            self.validate_node(value, current, &current_pointer, path)?;
        }
        refs.clear();
        Ok(())
    }

    fn validate_node(
        &self,
        value: &Value,
        node: &Value,
        pointer: &str,
        path: &str,
    ) -> Result<(), ValidationError> {
        if let Some(kinds) = node.get("type").filter(|v| !matches!(v, Value::None)) {
            let names = iterable(kinds, pointer, "type")?;
            let names: Vec<&str> = names
                .iter()
                .filter_map(|v| {
                    if let Value::Str(s) = v {
                        Some(s.as_str())
                    } else {
                        None
                    }
                })
                .collect();
            if !names.iter().any(|name| matches_type(value, name)) {
                return Err(violation(
                    path,
                    format!("expected {}, got {}", names.join("|"), describe(value)),
                ));
            }
        }
        if let Some(enumeration) = node.get("enum").filter(|_| !is_open_enum(pointer)) {
            let contains = match enumeration {
                Value::List(items) => items.contains(value),
                Value::Str(s) => {
                    if let Value::Str(v) = value {
                        s.contains(v)
                    } else {
                        return Err(SchemaError(format!(
                            "{pointer}: enum membership requires a string"
                        ))
                        .into());
                    }
                }
                Value::Dict(items) => {
                    if let Value::Str(v) = value {
                        items.iter().any(|(k, _)| k == v)
                    } else if matches!(value, Value::List(_) | Value::Dict(_)) {
                        return Err(SchemaError(format!(
                            "{pointer}: enum membership value is unhashable"
                        ))
                        .into());
                    } else {
                        false
                    }
                }
                _ => return Err(SchemaError(format!("{pointer}: enum is not iterable")).into()),
            };
            if !contains {
                // `str(enum)`: only a string differs from its `repr`.
                let allowed = match enumeration {
                    Value::Str(s) => s.clone(),
                    other => other.py_repr()?,
                };
                return Err(violation(
                    path,
                    format!("{} is not one of {allowed}", value.py_repr()?),
                ));
            }
        }
        if let Value::Dict(items) = value {
            if let Some(required) = node.get("required") {
                for name in iterable(required, pointer, "required")? {
                    if matches!(name, Value::List(_) | Value::Dict(_)) {
                        return Err(SchemaError(format!(
                            "{pointer}: required entry is unhashable"
                        ))
                        .into());
                    }
                    let present = if let Value::Str(key) = &name {
                        value.get(key).is_some()
                    } else {
                        false
                    };
                    if !present {
                        return Err(violation(
                            path,
                            format!("missing required property {}", name.py_repr()?),
                        ));
                    }
                }
            }
            let properties = node.get("properties");
            let extra = node.get("additionalProperties");
            for (name, child) in items {
                if let Some(subschema) = properties.and_then(|p| p.get(name)) {
                    self.validate(
                        child,
                        subschema,
                        &format!("{pointer}/properties/{name}"),
                        &format!("{path}.{name}"),
                        &mut Vec::new(),
                    )?;
                } else if let Some(extra @ Value::Dict(_)) = extra {
                    self.validate(
                        child,
                        extra,
                        &format!("{pointer}/additionalProperties"),
                        &format!("{path}.{name}"),
                        &mut Vec::new(),
                    )?;
                }
            }
        } else if let (Value::List(items), Some(subschema)) = (value, node.get("items")) {
            for (index, child) in items.iter().enumerate() {
                self.validate(
                    child,
                    subschema,
                    &format!("{pointer}/items"),
                    &format!("{path}[{index}]"),
                    &mut Vec::new(),
                )?;
            }
        }
        Ok(())
    }
}

fn iterable(value: &Value, pointer: &str, keyword: &str) -> Result<Vec<Value>, SchemaError> {
    match value {
        Value::Str(_) if keyword == "type" => Ok(vec![value.clone()]),
        Value::Str(s) => Ok(s.chars().map(|c| Value::Str(c.to_string())).collect()),
        Value::List(v) => Ok(v.clone()),
        Value::Dict(v) => Ok(v.iter().map(|(k, _)| Value::Str(k.clone())).collect()),
        _ => Err(SchemaError(format!("{pointer}: {keyword} is not iterable"))),
    }
}

fn matches_type(value: &Value, name: &str) -> bool {
    match name {
        "object" => matches!(value, Value::Dict(_)),
        "array" => matches!(value, Value::List(_)),
        "string" => matches!(value, Value::Str(_)),
        "boolean" => matches!(value, Value::Bool(_)),
        "integer" => matches!(value, Value::Int(_)),
        "number" => matches!(value, Value::Int(_) | Value::Float(_)),
        "null" => matches!(value, Value::None),
        _ => false,
    }
}

fn describe(value: &Value) -> &str {
    if matches!(value, Value::None) {
        "null"
    } else {
        value.type_name()
    }
}

fn violation(path: &str, problem: String) -> ValidationError {
    ValidationError::Violation(SchemaViolation {
        path: path.into(),
        problem,
    })
}

/// Return the checked schema bundled with the controller.
pub fn schema() -> &'static Schema {
    static SCHEMA: LazyLock<Schema> = LazyLock::new(|| {
        let document =
            value::loads(include_str!("protocol_schema.json")).expect("vendored schema JSON");
        Schema::new(document).expect("valid vendored schema")
    });
    &SCHEMA
}
