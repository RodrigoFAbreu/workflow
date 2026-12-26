//! The operation of `functional_review`: `functional.calls`, a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/functional_wrappers.py` is the Python side and
//! describes the values.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use super::contract::{dict, list};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::functional_review::matchers::{self, Mark};
use crate::functional_review::{self as fr, Entry, Flow, ReviewError};
use crate::runtime::Raised;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("functional.calls", calls)];

pub(super) enum Failure {
    Case(BadRequest),
    Review(ReviewError),
}

impl From<BadRequest> for Failure {
    fn from(error: BadRequest) -> Self {
        Failure::Case(error)
    }
}

impl<E: Into<ReviewError>> From<E> for Failure {
    fn from(error: E) -> Self {
        Failure::Review(error.into())
    }
}

pub(super) type Answer<T = Value> = Result<T, Failure>;

pub(super) fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

pub(super) fn strings<T: AsRef<str>>(items: &[T]) -> Value {
    Value::List(items.iter().map(|item| string(item.as_ref())).collect())
}

pub(super) fn optional<T: Into<String>>(value: Option<T>) -> Value {
    value.map_or(Value::None, string)
}

fn size(value: usize) -> Value {
    Value::Int(value.to_string())
}

pub(super) fn items(value: &Value) -> Result<&[Value], BadRequest> {
    match value {
        Value::List(items) => Ok(items),
        other => Err(BadRequest(format!("expected a list, not {other:?}"))),
    }
}

pub(super) fn number(value: &Value) -> Result<i64, BadRequest> {
    let digits = match value {
        Value::Int(digits) => digits.parse().ok(),
        _ => None,
    };
    digits.ok_or_else(|| BadRequest(format!("expected a small number, not {value:?}")))
}

/// The bytes of a text or of `{"hex": ...}`.
pub(super) fn raw(value: &Value) -> Result<Vec<u8>, BadRequest> {
    let Some(hex) = value.get("hex") else {
        return Ok(text(value)?.as_bytes().to_vec());
    };
    let digits: Vec<char> = text(hex)?.chars().collect();
    let bytes = digits.chunks(2).map(|pair| {
        let pair: String = pair.iter().collect();
        u8::from_str_radix(&pair, 16).map_err(|_| BadRequest("bad hex".to_owned()))
    });
    bytes.collect()
}

pub(super) fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

pub(super) fn optional_text(value: &Value) -> Result<Option<String>, BadRequest> {
    match value {
        Value::None => Ok(None),
        value => Ok(Some(text(value)?.to_owned())),
    }
}

fn optional_number(value: &Value) -> Result<Option<i64>, BadRequest> {
    match value {
        Value::None => Ok(None),
        value => number(value).map(Some),
    }
}

/// `[ID, LABEL, TEXT]` for each flow.
pub(super) fn flows(value: &Value) -> Result<Vec<Flow>, BadRequest> {
    let flow = |value: &Value| match list(value)?.as_slice() {
        [flow_id, label, text] => Ok(Flow {
            flow_id: flow_id.clone(),
            label: label.clone(),
            text: text.clone(),
        }),
        _ => Err(BadRequest("a flow is [ID, LABEL, TEXT]".to_owned())),
    };
    items(value)?.iter().map(flow).collect()
}

pub(super) fn shown_flows(flows: &[Flow]) -> Value {
    let shown = |flow: &Flow| strings(&[&flow.flow_id, &flow.label, &flow.text]);
    Value::List(flows.iter().map(shown).collect())
}

fn entry(value: &Value) -> Result<Entry, BadRequest> {
    let field = |key: &str| field(value, key);
    let of = |key: &str| Ok::<_, BadRequest>(text(field(key))?.to_owned());
    Ok(Entry {
        flow_id: of("flow_id")?,
        status: of("status")?,
        summary: of("summary")?,
        reason: optional_text(field("reason"))?,
        log_path: PathBuf::from(of("log_path")?),
        log_digest: of("log_digest")?,
        log_content: match field("log_content") {
            Value::None => None,
            content => Some(raw(content)?),
        },
        rerun: optional_text(field("rerun"))?,
    })
}

pub(super) fn entries(value: &Value) -> Result<Vec<Entry>, BadRequest> {
    items(value)?.iter().map(entry).collect()
}

fn hex(bytes: &[u8]) -> Value {
    let digits = bytes.iter().map(|byte| format!("{byte:02x}"));
    dict(vec![("hex", string(digits.collect::<String>()))])
}

fn shown_entry(entry: &Entry) -> Value {
    dict(vec![
        ("flow_id", string(&entry.flow_id)),
        ("status", string(&entry.status)),
        ("summary", string(&entry.summary)),
        ("reason", optional(entry.reason.as_ref())),
        ("log_path", string(entry.log_path.to_string_lossy())),
        ("log_digest", string(&entry.log_digest)),
        (
            "log_content",
            entry.log_content.as_deref().map_or(Value::None, hex),
        ),
        ("rerun", optional(entry.rerun.as_ref())),
    ])
}

pub(super) fn shown_entries(entries: &[Entry]) -> Value {
    Value::List(entries.iter().map(shown_entry).collect())
}

fn ids(entries: &[&Entry]) -> Value {
    Value::List(entries.iter().map(|e| string(&e.flow_id)).collect())
}

fn constants() -> Value {
    let names = [
        ("ACTION_ID", fr::ACTION_ID),
        ("SATISFIED_BY", fr::SATISFIED_BY),
        ("ROW", fr::ROW),
        ("JOB_KIND", fr::JOB_KIND),
        ("RESULT_KIND", fr::RESULT_KIND),
        ("RESULTS_FILE", fr::RESULTS_FILE),
        ("CAUSE_TIMEOUT", fr::CAUSE_TIMEOUT),
        ("CAUSE_LEFT_OUT", fr::CAUSE_LEFT_OUT),
        ("FLOW_ID_PREFIX", fr::FLOW_ID_PREFIX),
        ("SECTION_TITLE", fr::SECTION_TITLE),
        ("EMPTY_NAME", fr::EMPTY_NAME),
        ("LABEL_RULE", fr::LABEL_RULE),
        ("UNREAD_FLOW_SHAPE", fr::UNREAD_FLOW_SHAPE),
        ("UNREAD_FLOW_FIX", fr::UNREAD_FLOW_FIX),
        ("HOST_RERUN_AREA", fr::HOST_RERUN_AREA),
        ("HOST_SETUP_AREA", fr::HOST_SETUP_AREA),
    ];
    let sizes = [
        ("ROUND_BOUND", fr::ROUND_BOUND as usize),
        ("MAX_RESULTS_BYTES", fr::MAX_RESULTS_BYTES),
        ("LOG_EXCERPT_CHARS", fr::LOG_EXCERPT_CHARS),
        ("SUMMARY_LIMIT", fr::SUMMARY_LIMIT),
        ("EVIDENCE_NAMES", fr::EVIDENCE_NAMES),
        ("NEAR_MISS_HEADINGS", fr::NEAR_MISS_HEADINGS),
    ];
    let tables = [
        ("OUTCOMES", &fr::OUTCOMES[..]),
        ("FAULT_GATES", fr::FAULT_GATES),
        ("GATES", &fr::GATES),
        ("STATUSES", &fr::STATUSES),
        ("REASONS", &fr::REASONS),
        ("NEVER_FLOWS", &fr::NEVER_FLOWS),
        ("FLOW_SHAPES", &fr::FLOW_SHAPES),
        ("QUALIFIERS", &fr::QUALIFIERS),
        ("SANDBOX_LIMITS", &fr::SANDBOX_LIMITS),
        ("SHARED_SANDBOX_LIMITS", fr::SHARED_SANDBOX_LIMITS),
    ];
    let names = names.into_iter().map(|(key, value)| (key, string(value)));
    let sizes = sizes.into_iter().map(|(key, value)| (key, size(value)));
    let tables = tables.into_iter().map(|(key, value)| (key, strings(value)));
    dict(names.chain(sizes).chain(tables).collect())
}

/// What each pattern makes of one line.
fn line(line: &str) -> Value {
    let mark = |found: Option<Mark>| match found {
        None => Value::None,
        Some(Mark::Label(label)) => strings(&["label", label]),
        Some(Mark::Token(token)) => strings(&["token", token]),
    };
    let fence = |found: Option<matchers::Fence>| {
        found.map_or(Value::None, |f| {
            Value::List(vec![size(f.length), string(f.info)])
        })
    };
    dict(vec![
        ("fence", fence(matchers::fence(line))),
        ("loose_fence", fence(matchers::loose_fence(line))),
        (
            "heading",
            matchers::heading(line).map_or(Value::None, |(level, title)| {
                Value::List(vec![size(level), string(title)])
            }),
        ),
        ("bold", mark(matchers::bold(line))),
        ("heading_mark", mark(matchers::heading_mark(line))),
        ("numbered", mark(matchers::numbered(line))),
        ("after_flow", optional(matchers::after_flow_word(line))),
        ("flow_label", optional(matchers::flow_label(line))),
        ("flow_word", string(matchers::flow_word(line))),
        ("link", optional(matchers::link_target(line))),
        (
            "is",
            Value::List(
                [
                    matchers::is_label(line),
                    matchers::is_old_label(line),
                    matchers::is_bold_labelled(line),
                    matchers::is_section_end(line),
                    matchers::opens_region(line),
                    matchers::is_bold_flow(line),
                    matchers::is_bold_flows(line),
                    matchers::is_flows_introducer(line),
                    matchers::is_separator(line),
                    matchers::is_only_fence(line),
                    matchers::starts_with_exit(line),
                ]
                .map(Value::Bool)
                .into(),
            ),
        ),
    ])
}

/// A call of the checklist's readers with `files`, `{PATH: TEXT or null}`; null is no reader. The
/// paths that it asked for are put into `asked`.
fn with_reader<T>(
    files: &Value,
    asked: &RefCell<Option<Vec<String>>>,
    read: impl FnOnce(Option<fr::ReadFile>) -> fr::Result<T>,
) -> Answer<T> {
    if matches!(files, Value::None) {
        return Ok(read(None)?);
    }
    *asked.borrow_mut() = Some(Vec::new());
    let reader = |path: &str| {
        asked
            .borrow_mut()
            .iter_mut()
            .for_each(|asked| asked.push(path.to_owned()));
        Ok(match files.get(path) {
            Some(Value::Str(content)) => Some(content.clone()),
            _ => None,
        })
    };
    Ok(read(Some(&reader))?)
}

fn call(name: &str, args: &[Value], asked: &RefCell<Option<Vec<String>>>) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let arg = |index: usize| text(any(index));
    let run = |head: usize| {
        Ok::<_, BadRequest>(fr::Run {
            head: arg(head)?,
            checklist_blob: arg(head + 1)?,
            job_id: arg(head + 2)?,
        })
    };
    Ok(match name {
        "constants" => constants(),
        "line" => line(arg(0)?),
        "checklist_section" => fr::checklist_section(arg(0)?).map_or(Value::None, |found| {
            dict(vec![
                ("level", size(found.level)),
                ("lines", strings(&found.lines)),
                ("first_line", size(found.first_line)),
            ])
        }),
        "read_flows" => shown_flows(&with_reader(any(1), asked, |reader| {
            fr::read_flows(text(any(0)).unwrap_or_default(), reader)
        })?),
        "host_setup" => with_reader(any(1), asked, |reader| {
            fr::host_setup(text(any(0)).unwrap_or_default(), reader)
        })?
        .map_or(Value::None, |lines| strings(&lines)),
        "host_commands" => strings(&fr::host_commands(&Flow {
            flow_id: "flow-1".to_owned(),
            label: "1".to_owned(),
            text: arg(0)?.to_owned(),
        })),
        "host_command_body" => optional(fr::host_command_body(arg(0)?)),
        "sha256_bytes" => string(fr::sha256_bytes(&raw(any(0))?)),
        "git_blob_id" => string(fr::git_blob_id(&raw(any(0))?)),
        "sha256_file" => string(fr::sha256_file(Path::new(arg(0)?))?),
        "validate_results" => {
            shown_entries(&fr::validate_results(Path::new(arg(0)?), &flows(any(1))?)?)
        }
        "bounded_summary" => string(fr::bounded_summary(arg(0)?)),
        "not_run_summary" => string(fr::not_run_summary(arg(0)?)),
        "not_run_log_name" => string(fr::not_run_log_name(arg(0)?)),
        "not_run_log" => {
            let [flow] = &flows(any(0))?[..] else {
                return Err(BadRequest("expected one flow".to_owned()).into());
            };
            let seconds = optional_number(any(3))?;
            hex(&fr::not_run_log(flow, arg(1)?, arg(2)?, seconds))
        }
        "complete_entries" => shown_entries(&fr::complete_entries(
            Path::new(arg(0)?),
            &flows(any(1))?,
            &entries(any(2))?,
            matches!(any(3), Value::Bool(true)),
            arg(4)?,
            optional_number(any(5))?,
        )),
        "log_excerpt" => {
            let limit = match any(1) {
                Value::None => fr::LOG_EXCERPT_CHARS,
                limit => usize::try_from(number(limit)?)
                    .map_err(|_| BadRequest("a negative limit".to_owned()))?,
            };
            string(fr::log_excerpt(&entry(any(0))?, limit)?)
        }
        "run_ref" => string(fr::run_ref(arg(0)?)),
        "evidence_input" => fr::evidence_input(&entry(any(0))?, run(1)?, arg(4)?, arg(5)?),
        "outcomes" => {
            let entries = entries(any(0))?;
            Value::List(vec![
                string(fr::outcome_of(&entries)),
                ids(&fr::defect_entries(&entries)),
                ids(&fr::environment_entries(&entries)),
            ])
        }
        "findings_text" => optional(fr::findings_text(
            &entries(any(0))?,
            &flows(any(1))?,
            run(2)?,
        )?),
        "as_mapping" => fr::as_mapping(&entry(any(0))?),
        "derive_writable_locations" => {
            let (admitted, refused) = fr::derive_writable_locations(arg(0)?, &list(any(1))?);
            let refused = refused.iter().map(|r| strings(&[&r.pattern, &r.reason]));
            Value::List(vec![strings(&admitted), Value::List(refused.collect())])
        }
        "tester_prompt" => prompt(any(0), any(1))?,
        "sandbox_limits_note" => string(fr::sandbox_limits_note()),
        _ => return Err(BadRequest(format!("no function {name}")).into()),
    })
}

fn prompt(given: &Value, options: &Value) -> Answer {
    let option = |key: &str| field(options, key);
    let refused = items(option("refused"))?
        .iter()
        .map(|pair| match list(pair)?.as_slice() {
            [pattern, reason] => Ok(fr::RefusedPattern {
                pattern: pattern.clone(),
                reason: reason.clone(),
            }),
            _ => Err(BadRequest("a refusal is [PATTERN, REASON]".to_owned())),
        });
    let refused = refused.collect::<Result<Vec<_>, _>>()?;
    let own = match option("limits") {
        Value::None => None,
        limits => Some(list(limits)?),
    };
    let own: Option<Vec<&str>> = own
        .as_ref()
        .map(|limits| limits.iter().map(String::as_str).collect());
    let sandbox = fr::PromptFacts {
        clone_dir: Path::new(text(option("clone_dir"))?),
        output_dir: Path::new(text(option("output_dir"))?),
        head: text(option("head"))?,
        checklist_blob: text(option("checklist_blob"))?,
        writable: &list(option("writable"))?,
        refused: &refused,
        timeout_seconds: number(option("timeout_seconds"))?,
        limits: own.as_deref().unwrap_or(&fr::SANDBOX_LIMITS),
    };
    Ok(string(fr::tester_prompt(&flows(given)?, &sandbox)))
}

/// The outcome of a call, by its kind. A mistake of the case is an error.
pub(super) fn answered(answer: Answer) -> Result<(&'static str, Value), BadRequest> {
    Ok(match answer {
        Ok(value) => ("ok", value),
        Err(Failure::Case(error)) => return Err(error),
        Err(Failure::Review(ReviewError::Refused(refusal))) => {
            let shown = dict(vec![
                ("class", string(refusal.kind.class_name())),
                ("code", string(refusal.kind.code())),
                ("message", string(refusal.message)),
                ("evidence", Value::Dict(refusal.evidence)),
            ]);
            ("refused", shown)
        }
        Err(Failure::Review(ReviewError::Interrupted)) => ("raised", string("KeyboardInterrupt: ")),
        Err(Failure::Review(ReviewError::Raised(Raised::Refusal(error)))) => {
            let shown = dict(vec![
                ("class", string(error.kind.class_name())),
                ("code", string(error.kind.code())),
                ("message", string(error.message)),
                ("evidence", Value::Dict(error.evidence)),
            ]);
            ("refused", shown)
        }
        Err(Failure::Review(ReviewError::Raised(Raised::Exception(error)))) => {
            ("raised", string(format!("{}: {error}", error.class())))
        }
    })
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        let asked = RefCell::new(None);
        let mut answer = vec![answered(call(text(name)?, args, &asked))?];
        answer.extend(asked.take().map(|asked| ("asked", strings(&asked))));
        answers.push(dict(answer));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
