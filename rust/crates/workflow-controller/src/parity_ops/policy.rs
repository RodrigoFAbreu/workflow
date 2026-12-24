//! Operations of `repo_policy` and `release_notes`: one, `policy.calls`, which makes a list of
//! calls. `rust/parity/components/controller/adapters/policy_wrappers.py` is the Python side.

use std::path::Path;

use workflow_core::errors::WorkflowError;

use super::{text, Args, BadRequest, Op, Outcome};
use crate::release_notes::{self as notes, Block, NotesProblem, Refusal, UsedBlock};
use crate::repo_policy::{self as policy, Command, PolicyError, RepositoryPolicy, Table};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("policy.calls", calls)];

type Answer = Result<Value, Failure>;

/// Why a call gave no value.
enum Failure {
    Case(BadRequest),
    Policy(PolicyError),
    Notes(Refusal),
    Raised(String),
}

impl From<BadRequest> for Failure {
    fn from(error: BadRequest) -> Self {
        Failure::Case(error)
    }
}

impl From<PolicyError> for Failure {
    fn from(error: PolicyError) -> Self {
        Failure::Policy(error)
    }
}

impl From<WorkflowError> for Failure {
    fn from(error: WorkflowError) -> Self {
        Failure::Policy(error.into())
    }
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<String>) -> Value {
    value.map_or(Value::None, Value::Str)
}

fn strings<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Value {
    let texts = values.into_iter().map(|value| string(value.as_ref()));
    Value::List(texts.collect())
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Dict(items.map(|(key, value)| (key.to_owned(), value)).into())
}

fn table(table: Table) -> Value {
    let items = table.into_iter().map(|(key, value)| (key, string(value)));
    Value::Dict(items.collect())
}

fn size(value: usize) -> Value {
    Value::Int(value.to_string())
}

fn list(value: &Value) -> Result<&[Value], BadRequest> {
    match value {
        Value::List(items) => Ok(items),
        other => Err(BadRequest(format!("expected a list, not {other:?}"))),
    }
}

/// The bytes of a text or of `{"hex": ...}`.
fn raw(value: &Value) -> Result<Vec<u8>, BadRequest> {
    let Some(hex) = value.get("hex") else {
        return Ok(text(value)?.as_bytes().to_vec());
    };
    let bad = || BadRequest("bad hex".to_owned());
    let digits: Vec<char> = text(hex)?.chars().collect();
    let bytes = digits.chunks(2).map(|pair| {
        let pair: String = pair.iter().collect();
        u8::from_str_radix(&pair, 16).map_err(|_| bad())
    });
    bytes.collect()
}

fn shown_bytes(bytes: Vec<u8>) -> Value {
    String::from_utf8(bytes).map_or_else(
        |error| {
            let hex = error.as_bytes().iter().map(|byte| format!("{byte:02x}"));
            dict([("hex", string(hex.collect::<String>()))])
        },
        Value::Str,
    )
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut answers = Vec::new();
    for call in list(args.required(0, "requests")?)? {
        let [name, args @ ..] = list(call)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        let answer = match text(name)?.split_once('.') {
            Some(("repo_policy", name)) => policy_call(name, args),
            Some(("policy", name)) => method_call(name, args),
            Some(("release_notes", name)) => notes_call(name, args),
            _ => return Err(BadRequest(format!("no module of {name:?}"))),
        };
        answers.push(match answer {
            Ok(value) => dict([("ok", value)]),
            Err(Failure::Case(error)) => return Err(error),
            Err(Failure::Raised(shown)) => dict([("raised", string(shown))]),
            Err(Failure::Notes(refusal)) => dict([
                ("raised", string(format!("NotesRefused: {refusal}"))),
                (
                    "refusal",
                    dict([
                        ("outcome", string(refusal.outcome)),
                        ("problems", strings(&refusal.problems)),
                        ("supersedable", Value::Bool(refusal.supersedable)),
                        ("work_items", strings(&refusal.work_items)),
                    ]),
                ),
            ]),
            Err(Failure::Policy(error)) => match error.into() {
                Outcome::Refusal {
                    class,
                    code,
                    message,
                    evidence,
                } => dict([(
                    "refused",
                    dict([
                        ("class", string(class)),
                        ("code", string(code)),
                        ("message", string(message)),
                        ("evidence", evidence),
                    ]),
                )]),
                Outcome::Exception { class, message } => {
                    dict([("raised", string(format!("{class}: {message}")))])
                }
                other => return Err(BadRequest(format!("no failure: {other:?}"))),
            },
        });
    }
    Ok(Outcome::Value(Value::List(answers)))
}

/// The argument at `index`.
fn at(args: &[Value], index: usize) -> Result<&Value, BadRequest> {
    args.get(index)
        .ok_or_else(|| BadRequest(format!("missing argument {index}")))
}

/// A revision argument, `HEAD` by default as in Python.
fn rev(args: &[Value], index: usize) -> Result<&str, BadRequest> {
    args.get(index).map_or(Ok("HEAD"), text)
}

/// The items of a dict of texts.
fn pairs(value: &Value) -> Result<Vec<(&str, &str)>, BadRequest> {
    match value {
        Value::Dict(items) => items
            .iter()
            .map(|(key, value)| Ok((key.as_str(), text(value)?)))
            .collect(),
        other => Err(BadRequest(format!("expected a dict, not {other:?}"))),
    }
}

fn command(command: &Command) -> Value {
    dict([
        ("argv", strings(&command.argv)),
        ("env", table(command.env.clone())),
    ])
}

fn shown_policy(parsed: Option<RepositoryPolicy>) -> Value {
    let Some(parsed) = parsed else {
        return Value::None;
    };
    let switches = [
        policy::milestone_branches_enabled(Some(&parsed)),
        policy::release_enabled(Some(&parsed)),
    ];
    let uses_release_notes = parsed.release.uses_release_notes();
    let (branches, release) = (parsed.milestone_branches, parsed.release);
    let release_notes = branches.release_notes.map_or(Value::None, |found| {
        dict([
            ("path", string(found.path)),
            ("heading", string(found.heading)),
        ])
    });
    let branches = dict([
        ("enabled", Value::Bool(branches.enabled)),
        ("branch_format", string(branches.branch_format)),
        ("draft", Value::Bool(branches.draft)),
        (
            "ready_requires_green_checks",
            Value::Bool(branches.ready_requires_green_checks),
        ),
        ("merge_method", string(branches.merge_method)),
        ("release_notes", release_notes),
        ("auto_merge", Value::Bool(branches.auto_merge)),
        ("release_workflow", string(branches.release_workflow)),
    ]);
    let release = dict([
        ("enabled", Value::Bool(release.enabled)),
        ("trigger", string(release.trigger)),
        ("version_source_kind", optional(release.version_source_kind)),
        ("version_source_path", optional(release.version_source_path)),
        ("version_scheme", string(release.version_scheme)),
        ("tag_format", string(release.tag_format)),
        ("abandoned_tags", strings(release.abandoned_tags)),
        ("build", command(&release.build)),
        ("verify", command(&release.verify)),
        ("artifact_paths", strings(release.artifact_paths)),
        ("checksums", string(release.checksums)),
        ("publication_kind", string(release.publication_kind)),
        ("publication_title", string(release.publication_title)),
        ("publication_notes", string(release.publication_notes)),
        ("change_types", table(release.change_types)),
        ("bump_overrides", table(release.bump_overrides)),
    ]);
    dict([
        ("sha256", string(parsed.sha256)),
        ("trunk_branch", string(parsed.trunk_branch)),
        ("trunk_remote", string(parsed.trunk_remote)),
        ("forge_kind", string(parsed.forge_kind)),
        ("forge_repository", string(parsed.forge_repository)),
        ("milestone_branches", branches),
        ("release", release),
        ("uses_release_notes", Value::Bool(uses_release_notes)),
        ("switches", Value::List(switches.map(Value::Bool).to_vec())),
    ])
}

fn policy_call(name: &str, args: &[Value]) -> Answer {
    let arg = |index: usize| text(at(args, index)?);
    let root = || Ok::<_, BadRequest>(Path::new(arg(0)?));
    Ok(match name {
        "constants" => policy_constants(),
        "is_work_item_id" => Value::Bool(policy::is_work_item_id(arg(0)?)),
        "switches_without_policy" => Value::List(vec![
            Value::Bool(policy::milestone_branches_enabled(None)),
            Value::Bool(policy::release_enabled(None)),
        ]),
        "template_placeholders" => {
            let allowed = list(at(args, 2)?)?.iter().map(text);
            let allowed = allowed.collect::<Result<Vec<_>, _>>()?;
            strings(policy::template_placeholders(arg(0)?, arg(1)?, &allowed)?)
        }
        "render" => string(policy::render(arg(0)?, &pairs(at(args, 1)?)?)?),
        "parse_policy" => shown_policy(Some(policy::parse_policy(&raw(at(args, 0)?)?)?)),
        "document" => {
            let raw = raw(at(args, 0)?)?;
            let parsed = policy::parse_policy(&raw)?;
            Value::List(vec![parsed.data, Value::Bool(parsed.raw == raw)])
        }
        "parse_committed_policy" => {
            let raw = match at(args, 0)? {
                Value::None => None,
                given => Some(raw(given)?),
            };
            shown_policy(policy::parse_committed_policy(raw.as_deref(), arg(1)?)?)
        }
        "read_committed_policy" => {
            shown_policy(policy::read_committed_policy(root()?, rev(args, 1)?)?)
        }
        "read_committed_policy_bytes" => {
            policy::read_committed_policy_bytes(root()?, rev(args, 1)?)?
                .map_or(Value::None, shown_bytes)
        }
        "read_committed_version" => {
            let parsed = policy::parse_policy(&raw(at(args, 1)?)?)?;
            let rev = rev(args, 2)?;
            string(policy::read_committed_version(root()?, &parsed, rev)?)
        }
        _ => return Err(BadRequest(format!("no function {name}")).into()),
    })
}

fn policy_constants() -> Value {
    let sorted = |names: &[&str]| {
        let mut names = names.to_vec();
        names.sort_unstable();
        strings(names)
    };
    dict([
        ("POLICY_PATH", string(policy::POLICY_PATH)),
        ("SCHEMA_VERSION", Value::int(policy::SCHEMA_VERSION)),
        ("PLACEHOLDERS", sorted(policy::PLACEHOLDERS)),
        ("VERSION_SOURCES", sorted(policy::VERSION_SOURCES)),
        ("VERSION_SCHEMES", sorted(policy::VERSION_SCHEMES)),
        ("COMMAND_KINDS", sorted(policy::COMMAND_KINDS)),
        ("PUBLICATION_KINDS", sorted(policy::PUBLICATION_KINDS)),
        ("FORGE_KINDS", sorted(policy::FORGE_KINDS)),
        (
            "TRIGGER_VERSION_CHANGE",
            string(policy::TRIGGER_VERSION_CHANGE),
        ),
        (
            "TRIGGER_CONVENTIONAL_COMMIT",
            string(policy::TRIGGER_CONVENTIONAL_COMMIT),
        ),
        ("RELEASE_TRIGGERS", sorted(policy::RELEASE_TRIGGERS)),
        ("MERGE_METHOD_MERGE", string(policy::MERGE_METHOD_MERGE)),
        ("MERGE_METHOD_SQUASH", string(policy::MERGE_METHOD_SQUASH)),
        ("MERGE_METHODS", sorted(policy::MERGE_METHODS)),
        (
            "DEFAULT_RELEASE_WORKFLOW",
            string(policy::DEFAULT_RELEASE_WORKFLOW),
        ),
        ("WORK_ITEM_ID_PATTERN", string(policy::WORK_ITEM_ID_PATTERN)),
    ])
}

/// A method of the policy whose bytes are the first argument.
fn method_call(name: &str, args: &[Value]) -> Answer {
    let parsed = policy::parse_policy(&raw(at(args, 0)?)?)?;
    let (branches, release) = (&parsed.milestone_branches, &parsed.release);
    let arg = || text(at(args, 1)?);
    let rendered = |command: &Command| -> Answer {
        let (argv, env) = command.render(&pairs(at(args, 1)?)?)?;
        Ok(Value::List(vec![strings(argv), table(env)]))
    };
    Ok(match name {
        "build" => rendered(&release.build)?,
        "verify" => rendered(&release.verify)?,
        "branch_name" => string(branches.branch_name(arg()?)?),
        "path_for" => match &branches.release_notes {
            Some(found) => string(found.path_for(arg()?)?),
            None => return Err(BadRequest("no release notes".to_owned()).into()),
        },
        "read_version" => string(release.read_version(arg()?)?),
        "version_key" => {
            let key = release.version_key(arg()?)?;
            Value::List(key.numbers().map(|n| Value::Int(n.to_owned())).to_vec())
        }
        "tag_for" => string(release.tag_for(arg()?)?),
        "version_of_tag" => optional(release.version_of_tag(arg()?)),
        _ => return Err(BadRequest(format!("no method {name}")).into()),
    })
}

fn problem(found: Option<NotesProblem>) -> Value {
    found.map_or(Value::None, |found| {
        let describe = string(found.describe());
        dict([
            ("rule", string(found.rule)),
            ("line", found.line.map_or(Value::None, size)),
            ("excerpt", string(found.excerpt)),
            ("remedy", string(found.remedy)),
            ("describe", describe),
        ])
    })
}

fn block(block: Block) -> Value {
    dict([
        ("work_item_id", string(block.work_item_id)),
        ("digest", optional(block.digest)),
        ("notes", optional(block.notes)),
        ("problem", optional(block.problem)),
    ])
}

fn notes_call(name: &str, args: &[Value]) -> Answer {
    let arg = |index: usize| text(at(args, index)?);
    Ok(match name {
        "constants" => dict([
            (
                "CONTROLLER_MARKER_TEXT",
                string(notes::CONTROLLER_MARKER_TEXT),
            ),
            ("MARKER_LINE_PREFIX", string(notes::MARKER_LINE_PREFIX)),
            ("END_MARKER", string(notes::END_MARKER)),
            ("MAX_LINE_BYTES", size(notes::MAX_LINE_BYTES)),
            ("MAX_BODY_CHARS", size(notes::MAX_BODY_CHARS)),
            ("MISSING", string(notes::MISSING)),
            ("UNREADABLE", string(notes::UNREADABLE)),
            ("UNVERIFIED", string(notes::UNVERIFIED)),
        ]),
        "digest" => string(notes::digest(arg(0)?)),
        "trim" => string(notes::trim(arg(0)?)),
        "extract_section" => optional(notes::extract_section(arg(0)?, arg(1)?)),
        "start_marker" => string(notes::start_marker(arg(0)?, arg(1)?)),
        "render_block" => string(notes::render_block(arg(0)?, arg(1)?)),
        "notes_problem" => problem(notes::notes_problem(arg(0)?)),
        "paragraphs" => strings(notes::paragraphs(arg(0)?)),
        "paragraph_problem" => problem(notes::paragraph_problem(arg(0)?, None)?),
        "block_problem" => problem(notes::block_problem(arg(0)?, arg(1)?, None)?),
        "has_marker_line" => Value::Bool(notes::has_marker_line(&raw(at(args, 0)?)?)),
        "parse_message" => {
            let parsed = notes::parse_message(&raw(at(args, 0)?)?)
                .map_err(|error| Failure::Raised(format!("NotUtf8Error: {error}")))?;
            let damaged = parsed.blocks.iter().map(|b| Value::Bool(b.damaged()));
            let damaged = Value::List(damaged.collect());
            dict([
                (
                    "blocks",
                    Value::List(parsed.blocks.into_iter().map(block).collect()),
                ),
                ("unattributable", strings(parsed.unattributable)),
                ("damaged", damaged),
            ])
        }
        "render_text" => {
            let mut used = Vec::new();
            for item in list(at(args, 0)?)? {
                let item = list(item)?;
                let notes = match at(item, 1)? {
                    Value::None => None,
                    given => Some(text(given)?.to_owned()),
                };
                used.push(UsedBlock {
                    commit: "c".to_owned(),
                    block: Block {
                        work_item_id: text(at(item, 0)?)?.to_owned(),
                        digest: None,
                        notes,
                        problem: None,
                    },
                });
            }
            string(notes::render_text(&used))
        }
        "resolve" => resolve(list(at(args, 0)?)?)?,
        _ => return Err(BadRequest(format!("no function {name}")).into()),
    })
}

fn resolve(messages: &[Value]) -> Answer {
    let mut read = Vec::new();
    for message in messages {
        let message = list(message)?;
        read.push((text(at(message, 0)?)?, raw(at(message, 1)?)?));
    }
    let messages: Vec<(&str, &[u8])> = read.iter().map(|(c, raw)| (*c, raw.as_slice())).collect();
    let found = notes::resolve(&messages).map_err(Failure::Notes)?;
    let summary = string(found.summary());
    let used = found.used.into_iter().map(|used| {
        dict([
            ("commit", string(used.commit)),
            ("block", block(used.block)),
        ])
    });
    let superseded = found
        .superseded
        .iter()
        .map(|(commit, item)| strings([commit, item]));
    Ok(dict([
        ("text", string(found.text)),
        ("used", Value::List(used.collect())),
        ("superseded", Value::List(superseded.collect())),
        ("summary", summary),
    ]))
}
