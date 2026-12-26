//! The identity of an occurrence, its idempotency key and its request body.
//!
//! The server drops a repeated key, so each of these is a function of its arguments alone and must
//! stay the same, byte for byte, from one release to the next.

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{py_name, py_normalize, str_units};
use workflow_core::pyfmt::py_strip;

use super::mapping::resolve;
use crate::value::Value;

pub const LANE: &str = "workflow-controller";
pub const DEFAULT_CONTEXT: &str = "workflow-controller";

const TITLE_LIMIT: usize = 200;
const MESSAGE_LIMIT: usize = 4000;
const CONTEXT_LIMIT: usize = 200;
pub const KEY_LIMIT: usize = 128;
const LINK_LIMIT: usize = 2000;

/// `text[:limit]`: characters, not bytes.
fn first(text: &str, limit: usize) -> &str {
    text.char_indices()
        .nth(limit)
        .map_or(text, |(end, _)| &text[..end])
}

/// `text` with each character outside `[A-Za-z0-9._:-]` and `also` replaced by a `-`.
fn dashed(text: impl Iterator<Item = char>, also: &str) -> String {
    text.map(|c| {
        if c.is_ascii_alphanumeric() || "._:-".contains(c) || also.contains(c) {
            c
        } else {
            '-'
        }
    })
    .collect()
}

/// SignalHub's rule for `context`: letters, digits and `. _ : / -`, a letter or digit first, at
/// most 200 characters. An empty result is [`DEFAULT_CONTEXT`].
pub fn sanitize_context(text: &str) -> String {
    let cleaned = dashed(text.chars(), "/");
    let cleaned = cleaned.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    match first(cleaned, CONTEXT_LIMIT) {
        "" => DEFAULT_CONTEXT.to_owned(),
        context => context.to_owned(),
    }
}

/// The name of the repository's directory, sanitised. Each byte of a name that is not UTF-8 counts
/// as one character, as in Python's `str` of a path.
pub fn repository_name(repo_root: &Path) -> String {
    let normal = py_normalize(repo_root);
    if py_name(&normal).is_empty() {
        return DEFAULT_CONTEXT.to_owned();
    }
    let name = normal.as_os_str().as_encoded_bytes();
    let name = name.rsplit(|b| *b == b'/').next().unwrap_or_default();
    let name: String = str_units(name)
        .into_iter()
        .map(|unit| char::from_u32(unit).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    sanitize_context(&name)
}

pub fn context_for(repository: &str, work_item: Option<&str>) -> String {
    match work_item.filter(|item| !item.is_empty()) {
        Some(item) => sanitize_context(&format!("{repository}/{item}")),
        None => sanitize_context(repository),
    }
}

/// The SHA-256 of the parts as Python's `str` shows them, joined by `|`; `None` is empty. A
/// `ValueError` for an integer over the 4300-digit limit.
pub fn identity(parts: &[&Value]) -> Result<String, WorkflowError> {
    let parts = parts
        .iter()
        .map(|part| match part {
            Value::None => Ok(String::new()),
            Value::Str(text) => Ok(text.clone()),
            other => other.py_repr(),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(sha256_hex(parts.join("|").as_bytes()))
}

fn text(value: &str) -> Value {
    Value::Str(value.to_owned())
}

/// A lifecycle gate: a step that meets the same gate in the same state gets the same identity.
pub fn lifecycle_gate_identity(
    work_item: &str,
    phase: &str,
    state_revision: &Value,
    code: &str,
) -> Result<String, WorkflowError> {
    identity(&[
        &text("lifecycle-gate"),
        &text(work_item),
        &text(phase),
        state_revision,
        &text(code),
    ])
}

/// A branch gate; the caller chooses `occurrence` for each gate.
pub fn branch_gate_identity(
    work_item: &str,
    binding_generation: &Value,
    code: &str,
    occurrence: &Value,
) -> Result<String, WorkflowError> {
    identity(&[
        &text("branch-gate"),
        &text(work_item),
        binding_generation,
        &text(code),
        occurrence,
    ])
}

/// One line of the usage events.
pub fn usage_identity(
    event: &str,
    at: &Value,
    provider: &Value,
    token: &Value,
    run_id: &Value,
    repository: &str,
) -> Result<String, WorkflowError> {
    identity(&[&text(event), at, provider, token, run_id, &text(repository)])
}

/// A `usage_paused` hold: never the line's time or reason. `run_id` counts for the window
/// `run_cap` only.
pub fn usage_paused_identity(
    provider: &Value,
    window: &Value,
    repository: &str,
    occurrence: &Value,
    run_id: &Value,
) -> Result<String, WorkflowError> {
    let run_id = if matches!(window, Value::Str(window) if window == "run_cap") {
        run_id
    } else {
        &Value::None
    };
    identity(&[
        &text("usage_paused"),
        provider,
        window,
        &text(repository),
        occurrence,
        run_id,
    ])
}

/// `wc-<event type>-<repository>-<identity>`, in `[A-Za-z0-9._:-]`. When that is longer than 128
/// characters, the SHA-256 of repository and identity together stands for both.
pub fn idempotency_key(event_type: &str, repository: &str, ident: &str) -> String {
    let body = dashed(format!("{repository}-{ident}").chars(), "");
    let key = format!("wc-{event_type}-{body}");
    if key.chars().count() > KEY_LIMIT {
        return format!("wc-{event_type}-{}", sha256_hex(body.as_bytes()));
    }
    key
}

/// An event that is ready to be sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub event_type: String,
    pub key: String,
    /// A dict in the order in which it is sent.
    pub body: Value,
}

/// What happened, as a caller describes it. Title, message, link and metadata must hold no job id,
/// run id, clock or other value of one invocation: the server compares the body of a repeated key.
#[derive(Clone, Copy, Debug, Default)]
pub struct Occurrence<'a> {
    pub repository: &'a str,
    pub ident: &'a str,
    pub title: &'a str,
    pub work_item: Option<&'a str>,
    pub message: Option<&'a str>,
    pub link: Option<&'a str>,
    /// The recorded time of the occurrence itself.
    pub occurred_at: Option<&'a str>,
    /// May replace a built-in field, which then keeps its place.
    pub metadata: &'a [(String, Value)],
}

/// Build the body and the key of one event. An unknown event type is a `KeyError`.
pub fn build_event<'a>(
    event_type: &str,
    what: &Occurrence<'a>,
    events_config: Option<&Value>,
) -> Result<Event, WorkflowError> {
    let resolved = resolve(event_type, events_config)?;
    let given = |value: Option<&'a str>| value.filter(|value| !value.is_empty());
    let field = |name: &str, value: &str| (name.to_owned(), text(value));

    let mut metadata = vec![
        field("lane", LANE),
        field("repository", what.repository),
        field("kind", resolved.kind),
        field("event_type", event_type),
    ];
    if let Some(item) = given(what.work_item) {
        metadata.push(field("work_item", item));
    }
    for (name, value) in what.metadata {
        match metadata.iter_mut().find(|(known, _)| known == name) {
            Some((_, old)) => *old = value.clone(),
            None => metadata.push((name.clone(), value.clone())),
        }
    }

    // An empty title gives the event type here too.
    let title = match py_strip(first(what.title, TITLE_LIMIT)) {
        "" => event_type,
        title => title,
    };
    let mut body = vec![
        field("category", &resolved.category),
        field("severity", &resolved.severity),
        field("title", title),
        field("context", &context_for(what.repository, what.work_item)),
        ("metadata".to_owned(), Value::Dict(metadata)),
    ];
    if let Some(message) = given(what.message) {
        body.push(field("message", first(message, MESSAGE_LIMIT)));
    }
    if let Some(link) = given(what.link) {
        let web = link.starts_with("http://") || link.starts_with("https://");
        if web && link.chars().count() <= LINK_LIMIT {
            body.push(field("link", link));
        }
    }
    if let Some(at) = given(what.occurred_at) {
        body.push(field("occurredAt", at));
    }
    Ok(Event {
        event_type: event_type.to_owned(),
        key: idempotency_key(event_type, what.repository, what.ident),
        body: Value::Dict(body),
    })
}
