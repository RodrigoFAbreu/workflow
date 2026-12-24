//! Port of `controller/conventional_commit.py`: Conventional Commit titles.

use crate::errors::{ControllerError, ErrorKind};
use crate::value::Value;
use std::collections::BTreeMap;
use workflow_core::pyfmt::{py_repr_list, py_repr_str};

/// Release bump names.
pub const MAJOR: &str = "major";
pub const MINOR: &str = "minor";
pub const PATCH: &str = "patch";
pub const NONE: &str = "none";

/// Bumps allowed in the caller's change type table.
pub const CHANGE_TYPE_BUMPS: &[&str] = &[MINOR, PATCH, NONE];

/// Bumps in ascending order.
pub const BUMPS: &[&str] = &[NONE, PATCH, MINOR, MAJOR];

const EXPECTED: &str =
    "expected 'type(scope)!: description': a lowercase type, an optional lowercase \
    scope in parentheses, an optional '!', then ': ' and a description";

/// A parsed Conventional Commit title.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Subject {
    pub r#type: String,
    pub scope: Option<String>,
    pub breaking: bool,
    pub description: String,
}

fn error(
    subject: &str,
    problem: &str,
    message: String,
    types: Option<&[String]>,
) -> ControllerError {
    let mut evidence = vec![
        ("subject".into(), Value::Str(subject.into())),
        ("problem".into(), Value::Str(problem.into())),
    ];
    if let Some(types) = types {
        evidence.push((
            "types".into(),
            Value::List(types.iter().cloned().map(Value::Str).collect()),
        ));
    }
    ControllerError::new(ErrorKind::InvalidTitleError, message).with_evidence(evidence)
}

/// Parse a title or return a grammar refusal.
pub fn parse(subject: &str) -> Result<Subject, ControllerError> {
    let s = subject.strip_suffix('\n').unwrap_or(subject);
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_lowercase() {
        i += 1;
    }
    let type_end = i;
    let mut scope = None;
    if bytes.get(i) == Some(&b'(') {
        i += 1;
        let start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_lowercase()
                || bytes[i].is_ascii_digit()
                || b"._/-".contains(&bytes[i]))
        {
            i += 1;
        }
        if i > start && bytes.get(i) == Some(&b')') {
            scope = Some(s[start..i].to_owned());
            i += 1;
        } else {
            // A malformed scope cannot match any other branch of the pattern.
            i = bytes.len();
        }
    }
    let breaking = bytes.get(i) == Some(&b'!');
    if breaking {
        i += 1;
    }
    if type_end > 0 && bytes.get(i..i.saturating_add(2)) == Some(b": ") {
        let description = &s[i + 2..];
        if let Some(first) = description.chars().next() {
            // Python str.isspace() accepts U+001C to U+001F; char::is_whitespace does not.
            if !first.is_whitespace()
                && !matches!(first, '\u{1c}'..='\u{1f}')
                && !description.contains('\n')
            {
                return Ok(Subject {
                    r#type: s[..type_end].into(),
                    scope,
                    breaking,
                    description: description.into(),
                });
            }
        }
    }
    Err(error(
        subject,
        "grammar",
        format!(
            "{} is not a Conventional Commit title: {EXPECTED}",
            py_repr_str(subject)
        ),
        None,
    ))
}

/// Classify a title using the caller's change type table.
pub fn bump<'a>(
    subject: &str,
    change_types: &'a BTreeMap<String, String>,
) -> Result<&'a str, ControllerError> {
    let parsed = parse(subject)?;
    let types: Vec<String> = change_types.keys().cloned().collect();
    let Some(release) = change_types.get(&parsed.r#type) else {
        return Err(error(
            subject,
            "unknown_type",
            format!(
                "{} has the unknown type {}; the allowed types are {}",
                py_repr_str(subject),
                py_repr_str(&parsed.r#type),
                py_repr_list(&types)
            ),
            Some(&types),
        ));
    };
    if !parsed.breaking {
        return Ok(release);
    }
    if release == NONE {
        return Err(error(
            subject,
            "breaking_none",
            format!(
                "{} marks a breaking change on {}, which releases nothing; a \
                breaking change must release: use `feat!` or `fix!`",
                py_repr_str(subject),
                py_repr_str(&parsed.r#type)
            ),
            Some(&types),
        ));
    }
    Ok(MAJOR)
}
