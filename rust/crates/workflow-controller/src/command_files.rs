//! Port of `controller/command_files.py`: the prompt that a Codex worker gets for a Workflow command.
//!
//! `.claude/commands/<name>.md` is the one copy of a command. [`render_command`] reads its front matter,
//! puts the arguments into its body, and refuses a command that only a person may run, also when the
//! arguments name one. It writes and starts nothing.

use std::path::Path;

use workflow_core::pyfmt::os::{path_text, py_is_dir, py_is_file, py_join, read_bytes};
use workflow_core::pyfmt::{decode_utf8_strict, py_repr_str, py_strip, splitlines};

use crate::decision::{
    carries_disable_model_invocation_flag, carries_user_confirmation_guard, command_file_names,
    stem,
};
use crate::errors::{ControllerError, ErrorKind};
use crate::value::Value;
use crate::worker::{assert_not_user_only, task_tokens, USER_ONLY_COMMANDS};

type Result<T> = std::result::Result<T, ControllerError>;

const DELIMITER: &str = "---";
const ARGUMENTS_TOKEN: &str = "$ARGUMENTS";
const STATE_WRITER: &str = "state_writer";
const USER_ONLY_FLAG: &str = "disable-model-invocation";
const REVIEW_SUBJECT: &str = "review-subject";

/// The prompt of a command, and what its front matter says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenderedCommand {
    pub name: String,
    pub prompt: String,
    /// Empty when the file has none, as `argument_hint`.
    pub description: String,
    pub argument_hint: String,
    pub state_writer: bool,
    /// `bundle`, `verdict` or `none`, when the file says it.
    pub review_subject: Option<String>,
}

/// A command and its file, for the refusals.
struct Command<'a> {
    name: &'a str,
    file: &'a Path,
}

impl Command<'_> {
    fn refuse(&self, cause: &str, message: &str, more: Vec<(&str, Value)>) -> ControllerError {
        let mut evidence = vec![
            ("cause", Value::Str(cause.to_owned())),
            ("command", Value::Str(self.name.to_owned())),
            ("file", Value::Str(path_text(self.file))),
        ];
        evidence.extend(more);
        let evidence = evidence
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value));
        let message = format!(
            "cannot render command {}: {message}",
            py_repr_str(self.name)
        );
        ControllerError::new(ErrorKind::CommandRenderError, message)
            .with_evidence(evidence.collect())
    }

    fn malformed(&self, key: Option<&str>, line: usize, why: &str) -> ControllerError {
        let mut more = Vec::new();
        if let Some(key) = key {
            more.push(("key", Value::Str(key.to_owned())));
        }
        more.push(("line", Value::int(line as i64)));
        self.refuse(
            "malformed_frontmatter",
            &format!("{why} (line {line})"),
            more,
        )
    }

    fn user_only(&self, message: String, token: &str) -> ControllerError {
        let text = |value: &str| Value::Str(value.to_owned());
        ControllerError::new(ErrorKind::UserOnlyCommandError, message).with_evidence(vec![
            ("command".to_owned(), text(self.name)),
            ("file".to_owned(), text(&path_text(self.file))),
            ("matched_token".to_owned(), text(token)),
        ])
    }

    fn is_user_only(&self, why: &str) -> ControllerError {
        let name = py_repr_str(self.name);
        let message = format!("refusing to render the user-only command {name}: {why}");
        self.user_only(message, self.name)
    }
}

/// A key of the front matter, its value and its line.
type Pair = (String, String, usize);

struct FrontMatter(Vec<Pair>);

impl FrontMatter {
    fn pair(&self, key: &str) -> Option<&Pair> {
        self.0.iter().find(|(known, _, _)| known == key)
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.pair(key).map(|(_, value, _)| value.as_str())
    }
}

/// The text of a file with its line ends as they are, or why it cannot be read.
fn read(path: &Path) -> std::result::Result<String, String> {
    let bytes = read_bytes(path).map_err(|error| error.text(path))?;
    decode_utf8_strict(&bytes).map_err(|error| error.to_string())
}

/// The value without the space around it and without one pair of quotes.
fn unquoted(value: &str) -> &str {
    let value = py_strip(value);
    let within = |quote: char| value.strip_prefix(quote)?.strip_suffix(quote);
    within('\'').or_else(|| within('"')).unwrap_or(value)
}

/// The front matter and the body of a command file.
fn parse(text: &str, command: &Command) -> Result<(FrontMatter, String)> {
    let is_end = |c: char| matches!(c, '\r' | '\n');
    let lines = splitlines(text, true);
    let opens = lines.first().map(|line| line.trim_end_matches(is_end));
    if opens != Some(DELIMITER) {
        return Err(command.malformed(None, 1, "the file does not open with a '---' line"));
    }
    let mut pairs: Vec<Pair> = Vec::new();
    for (index, line) in lines.iter().enumerate().skip(1) {
        let number = index + 1;
        let line = line.trim_end_matches(is_end);
        if line == DELIMITER {
            let found = FrontMatter(pairs);
            check_values(&found, number, command)?;
            return Ok((found, lines[number..].concat()));
        }
        if py_strip(line).is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(command.malformed(None, number, "a frontmatter line without a colon"));
        };
        let key = py_strip(key);
        let is_key = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
        let problem = if key.is_empty() || !key.chars().all(is_key) {
            "an invalid"
        } else if pairs.iter().any(|(known, _, _)| known == key) {
            "a duplicate"
        } else {
            pairs.push((key.to_owned(), unquoted(value).to_owned(), number));
            continue;
        };
        let why = format!("{problem} frontmatter key {}", py_repr_str(key));
        return Err(command.malformed(None, number, &why));
    }
    let why = "the frontmatter has no closing '---' line";
    Err(command.malformed(None, lines.len(), why))
}

/// Refuses a value that is not allowed, at its line, and a missing key at the closing line.
fn check_values(found: &FrontMatter, closing: usize, command: &Command) -> Result<()> {
    let bad = |key: &str, why: &str| {
        let line = found.pair(key).map_or(closing, |(_, _, line)| *line);
        Err(command.malformed(Some(key), line, why))
    };
    let is_flag = |value: &str| matches!(value, "true" | "false");
    if !found.get(STATE_WRITER).is_some_and(is_flag) {
        return bad(
            STATE_WRITER,
            "state_writer must be declared as true or false",
        );
    }
    if !found.get(USER_ONLY_FLAG).is_none_or(is_flag) {
        return bad(
            USER_ONLY_FLAG,
            "disable-model-invocation must be true or false",
        );
    }
    let is_subject = |value: &str| matches!(value, "bundle" | "verdict" | "none");
    if !found.get(REVIEW_SUBJECT).is_none_or(is_subject) {
        return bad(
            REVIEW_SUBJECT,
            "review-subject must be bundle, verdict or none",
        );
    }
    Ok(())
}

fn claims_user_only(text: &str) -> bool {
    carries_disable_model_invocation_flag(text) || carries_user_confirmation_guard(text)
}

/// Whether only a person may run the command of this file. One that cannot be read or parsed counts.
fn is_user_only_file(file: &Path) -> bool {
    let Ok(text) = read(file) else {
        return true;
    };
    let parsed = parse(&text, &Command { name: "", file });
    let flag = |(found, _): &(FrontMatter, String)| found.get(USER_ONLY_FLAG) == Some("true");
    claims_user_only(&text) || parsed.as_ref().map_or(true, flag)
}

/// The commands of the directory that only a person may run, and those that are always.
fn user_only_names(commands_dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = USER_ONLY_COMMANDS.map(str::to_owned).into();
    for name in command_file_names(commands_dir) {
        let file = py_join(commands_dir, Path::new(&name));
        if py_is_file(&file) && is_user_only_file(&file) {
            names.push(stem(&name.to_string_lossy()).to_owned());
        }
    }
    names
}

/// A lower-case letter or a digit, then up to 63 of these or `-`.
fn is_command_name(name: &str) -> bool {
    // `$` in Python also matches before a line end that is the last character.
    let name = name.strip_suffix('\n').unwrap_or(name);
    let is_plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    name.len() <= 64 && name.starts_with(is_plain) && name.chars().all(|c| is_plain(c) || c == '-')
}

/// The prompt for `<commands_dir>/<name>.md` with `arguments`. The body is used as it is written, but
/// for each `$ARGUMENTS`; the arguments are not searched again.
pub fn render_command(name: &str, arguments: &str, commands_dir: &Path) -> Result<RenderedCommand> {
    if !is_command_name(name) {
        let file = &py_join(commands_dir, Path::new("<invalid>"));
        let command = Command { name, file };
        return Err(command.refuse("unknown_command", "not a bare command name", vec![]));
    }
    if !py_is_dir(commands_dir) {
        let dir = path_text(commands_dir);
        let message = format!(
            "commands directory {} does not exist or is not a directory",
            py_repr_str(&dir)
        );
        let evidence = vec![("commands_dir".to_owned(), Value::Str(dir))];
        let error = ControllerError::new(ErrorKind::MissingCommandsDirectoryError, message);
        return Err(error.with_evidence(evidence));
    }
    let file = &py_join(commands_dir, Path::new(&format!("{name}.md")));
    let command = Command { name, file };
    if !py_is_file(file) {
        return Err(command.refuse("unknown_command", "no such command file", vec![]));
    }
    let text = read(file).map_err(|error| {
        let message = format!("the file cannot be read ({error})");
        command.refuse("unreadable", &message, vec![])
    })?;
    if claims_user_only(&text) {
        return Err(command.is_user_only("it carries the user-only flag or the confirmation guard"));
    }
    let user_only = user_only_names(commands_dir);
    let mut tokens = task_tokens(arguments).into_iter();
    if let Some(token) = tokens.find(|token| user_only.iter().any(|name| name == token)) {
        let message = format!(
            "refusing to render {}: its arguments name the user-only command {}",
            py_repr_str(name),
            py_repr_str(token)
        );
        return Err(command.user_only(message, token));
    }
    assert_not_user_only(&format!("/{name} {arguments}"))?;

    let (found, body) = parse(&text, &command)?;
    if found.get(USER_ONLY_FLAG) == Some("true") {
        return Err(command.is_user_only("its disable-model-invocation value is true"));
    }
    let of = |key: &str| found.get(key).unwrap_or_default().to_owned();
    let hint = of("argument-hint");
    if !arguments.is_empty() {
        let message = if hint.is_empty() {
            Some("the command declares no argument-hint")
        } else if !body.contains(ARGUMENTS_TOKEN) {
            Some("the body has no $ARGUMENTS token")
        } else {
            None
        };
        if let Some(message) = message {
            return Err(command.refuse("arguments_not_accepted", message, vec![]));
        }
    }
    Ok(RenderedCommand {
        name: name.to_owned(),
        prompt: body.replace(ARGUMENTS_TOKEN, arguments),
        description: of("description"),
        argument_hint: hint,
        state_writer: found.get(STATE_WRITER) == Some("true"),
        review_subject: found.get(REVIEW_SUBJECT).map(str::to_owned),
    })
}
