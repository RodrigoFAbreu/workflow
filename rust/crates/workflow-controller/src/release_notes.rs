//! Port of `controller/release_notes.py`: release notes that follow the milestone.
//!
//! One module for the notes block, so that its writer and its readers cannot drift apart: the
//! section of a milestone's narrative, the block with its start and end markers, the checks that
//! keep the block intact in a squash commit, the parser of commit messages, and the choice of the
//! blocks that a release uses.
//!
//! The rendered block and text end up in public commits and releases. Nothing here reads a tree
//! or the git host.

use std::fmt;

use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::{decode_utf8_strict, py_repr_str, py_split_ws, py_strip};

use crate::gitrepo::{self, GitRepoError};
use crate::repo_policy::{is_work_item_id, WORK_ITEM_ID_PATTERN};

/// Every Controller marker starts with this text; the notes must not hold it.
pub const CONTROLLER_MARKER_TEXT: &str = "<!-- workflow-controller:";
/// A marker line starts with this. GitHub's wrap breaks a line only at a space after it.
pub const MARKER_LINE_PREFIX: &str = "<!-- workflow-controller: release-notes";
/// Short enough that GitHub never wraps it.
pub const END_MARKER: &str = "<!-- workflow-controller: release-notes end -->";

/// GitHub's squash leaves a line of at most 72 characters alone, and 72 bytes are never more.
pub const MAX_LINE_BYTES: usize = 72;
/// GitHub's limit on a pull request body, in characters.
pub const MAX_BODY_CHARS: usize = 65536;

/// The lowercase hexadecimal SHA-256 of the notes' UTF-8 bytes.
pub fn digest(notes: &str) -> String {
    sha256_hex(notes.as_bytes())
}

/// Whether `text.strip()` is empty.
fn is_blank(text: &str) -> bool {
    py_strip(text).is_empty()
}

// ---------------------------------------------------------------------------
// The section and the block.
// ---------------------------------------------------------------------------

/// The lines without the outer blank ones, and without a final line break.
pub fn trim(text: &str) -> String {
    trim_lines(&text.split('\n').collect::<Vec<_>>())
}

fn trim_lines(lines: &[&str]) -> String {
    let filled = |line: &&str| !is_blank(line);
    let Some(first) = lines.iter().position(filled) else {
        return String::new();
    };
    let last = lines.iter().rposition(filled).unwrap_or(first);
    lines[first..=last].join("\n")
}

/// The section under the first line that is exactly `## <heading>`, up to the next line that
/// starts with `## `, trimmed. `None` without such a heading; empty for an empty section.
pub fn extract_section(text: &str, heading: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let title = format!("## {heading}");
    // The heading of a CRLF file still matches: its notes are found and then refused for their
    // carriage returns, never silently absent.
    let start = 1 + lines
        .iter()
        .position(|line| line.strip_suffix('\r').unwrap_or(line) == title)?;
    let length = lines[start..]
        .iter()
        .position(|line| line.starts_with("## "))
        .unwrap_or(lines.len() - start);
    Some(trim_lines(&lines[start..start + length]))
}

/// The start marker for a digest that the caller gives.
fn marker(work_item_id: &str, digest: &str) -> String {
    format!("{MARKER_LINE_PREFIX} work_item={work_item_id} sha256={digest} -->")
}

pub fn start_marker(work_item_id: &str, notes: &str) -> String {
    marker(work_item_id, &digest(notes))
}

/// The start marker, the notes and the end marker, without a final line break.
pub fn render_block(work_item_id: &str, notes: &str) -> String {
    format!(
        "{}\n{notes}\n{END_MARKER}",
        start_marker(work_item_id, notes)
    )
}

// ---------------------------------------------------------------------------
// The checks of the notes.
// ---------------------------------------------------------------------------

/// Why notes or a whole body cannot be carried by a squash commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotesProblem {
    pub rule: String,
    /// The line of the notes, from 1; `None` for a paragraph or the whole text.
    pub line: Option<usize>,
    /// The first characters of the offending line or paragraph.
    pub excerpt: String,
    pub remedy: String,
}

impl NotesProblem {
    fn new(rule: impl Into<String>, line: Option<usize>, text: &str, remedy: &str) -> Self {
        NotesProblem {
            rule: rule.into(),
            line,
            excerpt: text.chars().take(40).collect(),
            remedy: remedy.to_owned(),
        }
    }

    pub fn describe(&self) -> String {
        let place = self
            .line
            .map_or(String::new(), |line| format!("line {line} "));
        let excerpt = py_repr_str(&self.excerpt);
        format!("{place}{excerpt}: {}; {}", self.rule, self.remedy)
    }
}

/// The first line rule that the notes break.
pub fn notes_problem(notes: &str) -> Option<NotesProblem> {
    if is_blank(notes) {
        let rule = "the notes hold no non-blank line";
        return Some(NotesProblem::new(rule, None, notes, "write the notes"));
    }
    notes.split('\n').enumerate().find_map(|(index, line)| {
        let problem = |rule: String, remedy: &str| {
            Some(NotesProblem::new(rule, Some(index + 1), line, remedy))
        };
        if line.contains(CONTROLLER_MARKER_TEXT) {
            let rule = format!(
                "the notes contain the Controller marker text {}",
                py_repr_str(CONTROLLER_MARKER_TEXT)
            );
            return problem(rule, "remove the text");
        }
        if line.contains('\t') {
            let rule = "the line holds a tab".to_owned();
            return problem(rule, "replace the tab with spaces");
        }
        if line.contains('\r') {
            let rule = "the line holds a carriage return (CRLF line endings)".to_owned();
            return problem(rule, "use LF line endings");
        }
        if line.len() > MAX_LINE_BYTES {
            let rule = format!(
                "the line holds {} bytes of UTF-8, over the limit of {MAX_LINE_BYTES}",
                line.len()
            );
            let remedy = format!("wrap the section at {MAX_LINE_BYTES} columns or remove the text");
            return problem(rule, &remedy);
        }
        if line.ends_with(' ') {
            let rule = "the line ends in a space".to_owned();
            return problem(rule, "remove the trailing space");
        }
        None
    })
}

/// The runs of non-blank lines.
pub fn paragraphs(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    lines
        .split(|line| is_blank(line))
        .filter(|run| !run.is_empty())
        .map(|run| run.join("\n"))
        .collect()
}

/// What Git finds in one paragraph: [`gitrepo::parse_trailers`], or a test's stand-in.
pub type TrailerParser<'a> = dyn Fn(&str) -> Result<String, GitRepoError> + 'a;

/// The first paragraph rule that a whole body, or a block, breaks: its length, and no paragraph
/// that is a trailer block when it is parsed on its own.
pub fn paragraph_problem(
    text: &str,
    parse: Option<&TrailerParser>,
) -> Result<Option<NotesProblem>, GitRepoError> {
    let parse = parse.unwrap_or(&gitrepo::parse_trailers);
    let length = text.chars().count();
    if length > MAX_BODY_CHARS {
        let rule =
            format!("the text holds {length} characters, over GitHub's limit of {MAX_BODY_CHARS}");
        let problem = NotesProblem::new(rule, None, text, "shorten the notes");
        return Ok(Some(problem));
    }
    for paragraph in paragraphs(text) {
        if !is_blank(&parse(&paragraph)?) {
            let first = paragraph.split('\n').next().unwrap_or_default();
            return Ok(Some(NotesProblem::new(
                "the paragraph parses as a Git trailer block",
                None,
                first,
                "reword the paragraph or join it to its neighbour",
            )));
        }
    }
    Ok(None)
}

/// Every check of a block: the work item's id, the line rules, then the paragraph rules over the
/// rendered block.
pub fn block_problem(
    work_item_id: &str,
    notes: &str,
    parse: Option<&TrailerParser>,
) -> Result<Option<NotesProblem>, GitRepoError> {
    if !is_work_item_id(work_item_id) {
        let rule = format!("the work-item id does not match {WORK_ITEM_ID_PATTERN}");
        let remedy = "name a valid work-item id";
        return Ok(Some(NotesProblem::new(rule, None, work_item_id, remedy)));
    }
    if let Some(problem) = notes_problem(notes) {
        return Ok(Some(problem));
    }
    paragraph_problem(&render_block(work_item_id, notes), parse)
}

// ---------------------------------------------------------------------------
// The commit-message parser.
// ---------------------------------------------------------------------------

/// A message that holds a marker line is not valid UTF-8 (Python: a `ValueError`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotUtf8Error(pub String);

impl fmt::Display for NotUtf8Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotUtf8Error {}

/// One work item's block in one message. With a `problem` it is damaged, and then it has no notes
/// and no digest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Block {
    pub work_item_id: String,
    pub digest: Option<String>,
    pub notes: Option<String>,
    pub problem: Option<String>,
}

impl Block {
    fn damaged_by(work_item_id: String, problem: String) -> Self {
        Block {
            work_item_id,
            digest: None,
            notes: None,
            problem: Some(problem),
        }
    }

    pub fn damaged(&self) -> bool {
        self.problem.is_some()
    }
}

/// The blocks of one message in its order, at most one per work item, and why each other marker
/// names no work item.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ParsedMessage {
    pub blocks: Vec<Block>,
    pub unattributable: Vec<String>,
}

pub fn has_marker_line(raw: &[u8]) -> bool {
    raw.split(|byte| *byte == b'\n')
        .any(|line| line.starts_with(MARKER_LINE_PREFIX.as_bytes()))
}

/// A marker line that is no end marker, with its continuation lines.
struct Candidate {
    /// The index of its last line.
    last: usize,
    /// The lines joined, each run of whitespace one space.
    text: String,
    work_item_id: Option<String>,
    /// The digest that a sound marker records, or what is wrong with it.
    digest: Result<String, String>,
}

/// The work item and digest tokens of a whole start marker whose whitespace is single spaces.
fn marker_tokens(text: &str) -> Option<(&str, &str)> {
    let rest = text
        .strip_prefix(MARKER_LINE_PREFIX)?
        .strip_prefix(" work_item=")?;
    let mut words = rest.split(' ');
    let work_item = words.next()?;
    let digest = words.next()?.strip_prefix("sha256=")?;
    let closed = words.next() == Some("-->") && words.next().is_none();
    (closed && !work_item.is_empty() && !digest.is_empty()).then_some((work_item, digest))
}

/// The candidate that the marker line `index` opens: joined with the lines after it up to the
/// first `-->`. A blank line or another marker line ends the search.
fn candidate(lines: &[&str], index: usize) -> Candidate {
    let mut last = index;
    while !lines[last].contains("-->") {
        match lines.get(last + 1) {
            Some(next) if !is_blank(next) && !next.starts_with(MARKER_LINE_PREFIX) => last += 1,
            _ => break,
        }
    }
    let text = py_split_ws(&lines[index..=last].join(" ")).join(" ");
    // The first token of that name; an id that is not valid names no work item.
    let named = text
        .split(' ')
        .filter_map(|word| word.strip_prefix("work_item="))
        .find(|id| !id.is_empty())
        .filter(|id| is_work_item_id(id))
        .map(str::to_owned);
    let (work_item_id, digest) = match lines[last].find("-->") {
        None => (named, Err("the start marker has no closing -->".to_owned())),
        Some(at) if at + 3 != lines[last].len() => {
            let problem = "the start marker's --> does not end its line";
            (named, Err(problem.to_owned()))
        }
        Some(_) => match marker_tokens(&text) {
            None => {
                let shown = py_repr_str(&text);
                let problem = format!("the start marker {shown} is not well formed");
                (named, Err(problem))
            }
            Some((id, _)) if !is_work_item_id(id) => {
                let problem = format!(
                    "the start marker's work_item= token {} is not a work-item id",
                    py_repr_str(id)
                );
                (None, Err(problem))
            }
            Some((_, digest)) if !is_digest(digest) => {
                let problem = format!(
                    "the start marker's sha256= token {} is not 64 lowercase hexadecimal digits",
                    py_repr_str(digest)
                );
                (named, Err(problem))
            }
            Some((id, digest)) => (Some(id.to_owned()), Ok(digest.to_owned())),
        },
    };
    Candidate {
        last,
        text,
        work_item_id,
        digest,
    }
}

fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Ends a candidate at its end marker, the line `end`, or without one.
fn close(candidate: Candidate, lines: &[&str], end: Option<usize>, found: &mut ParsedMessage) {
    let notes = end.map(|end| lines[candidate.last + 1..end].join("\n"));
    let sound = candidate.digest.and_then(|digest| match notes {
        None => Err("the start marker has no end marker".to_owned()),
        Some(notes) if is_blank(&notes) => Err("the block's notes are empty".to_owned()),
        Some(notes) => Ok((digest, notes)),
    });
    let block = match (candidate.work_item_id, sound) {
        (Some(work_item_id), Ok((digest, notes))) => Block {
            work_item_id,
            digest: Some(digest),
            notes: Some(notes),
            problem: None,
        },
        (Some(work_item_id), Err(problem)) => Block::damaged_by(work_item_id, problem),
        (None, sound) => {
            // A sound marker always names its work item.
            let problem = sound.err().unwrap_or_default();
            let text = py_repr_str(&candidate.text);
            found.unattributable.push(format!("{text}: {problem}"));
            return;
        }
    };
    let id = &block.work_item_id;
    match found.blocks.iter_mut().find(|old| old.work_item_id == *id) {
        Some(old) => {
            let problem = "the message holds more than one block for the work item";
            *old = Block::damaged_by(block.work_item_id, problem.to_owned());
        }
        None => found.blocks.push(block),
    }
}

/// The notes blocks of one commit message. A message without a marker line gives nothing, in any
/// encoding; one with a marker line must be UTF-8.
///
/// Every marker line but the end marker opens a candidate, which takes the first end marker after
/// it unless another candidate opens first. One with a malformed start marker, no end marker or
/// blank notes is damaged: it belongs to its work item when it names a valid one, and to none
/// otherwise, as does an end marker that no candidate takes. Two blocks of one work item are one
/// damaged block.
pub fn parse_message(raw: &[u8]) -> Result<ParsedMessage, NotUtf8Error> {
    let mut found = ParsedMessage::default();
    if !has_marker_line(raw) {
        return Ok(found);
    }
    let text = decode_utf8_strict(raw).map_err(|error| {
        NotUtf8Error(format!(
            "the message holds a marker line and is not valid UTF-8 ({error})"
        ))
    })?;
    let lines: Vec<&str> = text.split('\n').collect();
    let mut open: Option<Candidate> = None;
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if line == END_MARKER {
            match open.take() {
                Some(candidate) => close(candidate, &lines, Some(index), &mut found),
                None => found.unattributable.push(format!(
                    "{} on line {} ends no block",
                    py_repr_str(END_MARKER),
                    index + 1
                )),
            }
        } else if line.starts_with(MARKER_LINE_PREFIX) {
            if let Some(candidate) = open.take() {
                close(candidate, &lines, None, &mut found);
            }
            let opened = candidate(&lines, index);
            index = opened.last;
            open = Some(opened);
        }
        index += 1;
    }
    if let Some(candidate) = open {
        close(candidate, &lines, None, &mut found);
    }
    Ok(found)
}

// ---------------------------------------------------------------------------
// A release range.
// ---------------------------------------------------------------------------

/// The outcomes of a [`Refusal`].
pub const MISSING: &str = "missing";
pub const UNREADABLE: &str = "unreadable";
pub const UNVERIFIED: &str = "unverified";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UsedBlock {
    pub commit: String,
    pub block: Block,
}

/// The notes of a release range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Resolution {
    pub text: String,
    pub used: Vec<UsedBlock>,
    /// `(commit, work item)` of each block that a newer one replaces.
    pub superseded: Vec<(String, String)>,
}

impl Resolution {
    pub fn summary(&self) -> String {
        let used = self
            .used
            .iter()
            .map(|used| format!("{} ({})", used.block.work_item_id, used.commit));
        let mut summary = format!("included {}", used.collect::<Vec<_>>().join(", "));
        if !self.superseded.is_empty() {
            let superseded = self
                .superseded
                .iter()
                .map(|(commit, item)| format!("{item} ({commit})"));
            summary.push_str("; superseded ");
            summary.push_str(&superseded.collect::<Vec<_>>().join(", "));
        }
        summary
    }
}

/// Why a release range has no notes that can be published. `supersedable` is false when no newer
/// block can clear it: a marker that names no work item, or a message that is not UTF-8.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Refusal {
    /// [`MISSING`], [`UNREADABLE`] or [`UNVERIFIED`].
    pub outcome: &'static str,
    pub problems: Vec<String>,
    pub supersedable: bool,
    pub work_items: Vec<String>,
}

/// The `NotesRefused` exception.
impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.problems.join("; "))
    }
}

impl std::error::Error for Refusal {}

/// One block is its notes; several each follow a `### <work item>` line, with blank lines between.
pub fn render_text(used: &[UsedBlock]) -> String {
    let notes = |used: &UsedBlock| used.block.notes.clone();
    if let [only] = used {
        return notes(only).unwrap_or_default();
    }
    let sections = used.iter().map(|used| {
        // Python writes the `None` of a damaged block, which `resolve` never passes.
        let notes = notes(used).unwrap_or_else(|| "None".to_owned());
        format!("### {}\n\n{notes}", used.block.work_item_id)
    });
    sections.collect::<Vec<_>>().join("\n\n")
}

/// The notes of a release range, from `(commit, message)` pairs, the oldest first. Each work item
/// uses the block of the newest commit that has one for it.
pub fn resolve(messages: &[(&str, &[u8])]) -> Result<Resolution, Refusal> {
    // The newest block of each work item, in the order in which the items first appear.
    let mut latest: Vec<((usize, usize), UsedBlock)> = Vec::new();
    let mut superseded = Vec::new();
    let mut unattributable = Vec::new();
    let mut not_utf8 = Vec::new();
    for (position, (commit, raw)) in messages.iter().enumerate() {
        let parsed = match parse_message(raw) {
            Ok(parsed) => parsed,
            Err(error) => {
                not_utf8.push(format!("commit {commit}: {error}"));
                continue;
            }
        };
        unattributable.extend(parsed.unattributable.into_iter().map(|problem| {
            format!("commit {commit}: a release-notes marker that names no work item: {problem}")
        }));
        for (index, block) in parsed.blocks.into_iter().enumerate() {
            let id = block.work_item_id.clone();
            let newest = UsedBlock {
                commit: (*commit).to_owned(),
                block,
            };
            let entry = ((position, index), newest);
            match latest
                .iter_mut()
                .find(|(_, old)| old.block.work_item_id == id)
            {
                Some(old) => {
                    superseded.push((old.1.commit.clone(), id));
                    *old = entry;
                }
                None => latest.push(entry),
            }
        }
    }
    let refusal = |outcome, problems, supersedable, work_items| Refusal {
        outcome,
        problems,
        supersedable,
        work_items,
    };
    if !not_utf8.is_empty() {
        return Err(refusal(UNREADABLE, not_utf8, false, Vec::new()));
    }
    if !unattributable.is_empty() {
        return Err(refusal(UNVERIFIED, unattributable, false, Vec::new()));
    }
    if latest.is_empty() {
        let problem = "no commit of the release range carries a release-notes block";
        return Err(refusal(MISSING, vec![problem.to_owned()], true, Vec::new()));
    }
    let (mut problems, mut failed) = (Vec::new(), Vec::new());
    for (_, UsedBlock { commit, block }) in &latest {
        let id = &block.work_item_id;
        let problem = if let Some(problem) = &block.problem {
            format!("commit {commit}: the block of {id} is damaged: {problem}")
        } else {
            let actual = digest(block.notes.as_deref().unwrap_or_default());
            let recorded = block.digest.as_deref().unwrap_or("None");
            if actual == recorded {
                continue;
            }
            format!(
                "commit {commit}: the notes of {id} have SHA-256 {actual}, the marker records \
                 {recorded}"
            )
        };
        problems.push(problem);
        failed.push(id.clone());
    }
    if !problems.is_empty() {
        return Err(refusal(UNVERIFIED, problems, true, failed));
    }
    // The order of the commits, and of the blocks in one message.
    latest.sort_by_key(|(place, _)| *place);
    let used: Vec<UsedBlock> = latest.into_iter().map(|(_, used)| used).collect();
    Ok(Resolution {
        text: render_text(&used),
        used,
        superseded,
    })
}
