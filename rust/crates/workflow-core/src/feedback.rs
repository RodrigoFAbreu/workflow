//! The review-feedback parsers and verdict checks of `workflow_fingerprint.py`
//! (port step 2a): `REVIEW_FEEDBACK.md` binding fields, the header block, the
//! `review_content_id`, reviewer model and review scope lines, the Optional
//! findings and `assert_verdict_well_formed`.
//!
//! The crate has no regex engine (D-008 keeps the dependency set closed), so each
//! pattern of the Python module is a hand-written matcher that follows the regex's
//! semantics for `str`: Unicode `\s`, `\d` and `\w` (`crate::pyfmt`), `^`/`$` per
//! line only at `\n` under `re.MULTILINE`, `re.IGNORECASE` folding of the pattern
//! letters (`i` also matches U+0130 and U+0131, `s` U+017F, `k` U+212A), and the
//! backtracking order of optional groups. Differential tests against Python cover them.

use std::collections::BTreeSet;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::errors::WorkflowError;
use crate::fingerprint::Fallible;
use crate::fingerprint_constants as c;
use crate::pyfmt::{
    is_decimal, is_punct_symbol_space, is_space, is_word, py_repr_value, py_type_name, splitlines,
};
use crate::pyfmt::{py_lower, py_repr_str, py_strip};

fn err(class: &str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::new(class, message)
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// `[ \t]*`.
fn skip_blank(s: &str) -> &str {
    s.trim_start_matches(is_blank)
}

/// `\s*`.
fn skip_space(s: &str) -> &str {
    s.trim_start_matches(is_space)
}

/// `(?:[-*][ \t]+)?`.
fn after_bullet(s: &str) -> &str {
    let mut it = s.chars();
    if let Some('-' | '*') = it.next() {
        let rest = it.as_str();
        let t = skip_blank(rest);
        if t.len() < rest.len() {
            return t;
        }
    }
    s
}

/// A pattern letter under `re.IGNORECASE`.
fn fold_eq(c: char, lit: char) -> bool {
    let l = lit.to_ascii_lowercase();
    if !l.is_ascii_alphabetic() {
        return c == lit;
    }
    c.to_ascii_lowercase() == l
        || match l {
            'i' => c == '\u{130}' || c == '\u{131}',
            's' => c == '\u{17f}',
            'k' => c == '\u{212a}',
            _ => false,
        }
}

/// `lit` matched case-insensitively at the start of `s`.
fn ci_prefix<'a>(s: &'a str, lit: &str) -> Option<&'a str> {
    let mut it = s.chars();
    for l in lit.chars() {
        if !fold_eq(it.next()?, l) {
            return None;
        }
    }
    Some(it.as_str())
}

/// `[ \t]+` after a case-insensitive word.
fn ci_word_then_blanks<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    let r = ci_prefix(s, word)?;
    let t = skip_blank(r);
    (t.len() < r.len()).then_some(t)
}

/// `$` at the end of the text or before a `\n`, after `\s*` (the `Status:` style tail).
fn space_then_line_end(rest: &str) -> bool {
    for c in rest.chars() {
        if c == '\n' {
            return true;
        }
        if !is_space(c) {
            return false;
        }
    }
    true
}

fn hex_run(s: &str, n: usize, upper: bool) -> Option<(&str, &str)> {
    let end = s
        .char_indices()
        .nth(n)
        .map(|(i, _)| i)
        .or((s.chars().count() == n).then_some(s.len()))?;
    let (head, tail) = s.split_at(end);
    head.chars()
        .all(|c| {
            c.is_ascii_digit() || ('a'..='f').contains(&c) || (upper && ('A'..='F').contains(&c))
        })
        .then_some((head, tail))
}

/// The start offset of every line in the `re.MULTILINE` sense (text start and after each `\n`).
fn line_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1))
}

fn match_hex_field(text: &str, label: &str, digits: usize) -> Option<String> {
    line_starts(text).find_map(|p| {
        let rest = skip_space(text[p..].strip_prefix(label)?);
        let (hex, tail) = hex_run(rest, digits, false)?;
        space_then_line_end(tail).then(|| hex.to_string())
    })
}

fn match_word_field(text: &str, label: &str) -> Option<String> {
    line_starts(text).find_map(|p| {
        let rest = skip_space(text[p..].strip_prefix(label)?);
        let run_len = rest.find(is_space).unwrap_or(rest.len());
        let (run, tail) = rest.split_at(run_len);
        (!run.is_empty() && space_then_line_end(tail)).then(|| run.to_string())
    })
}

fn match_status(text: &str) -> Option<String> {
    line_starts(text).find_map(|p| {
        let rest = skip_space(text[p..].strip_prefix("Status:")?);
        ["APPROVE", "REVISE", "BLOCK"].iter().find_map(|verb| {
            let tail = rest.strip_prefix(verb)?;
            space_then_line_end(tail).then(|| verb.to_string())
        })
    })
}

/// `parse_review_feedback_binding_fields(content)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindingFields {
    pub status: Option<String>,
    pub reviewed_bundle_id: Option<String>,
    pub reviewed_base_commit: Option<String>,
    pub work_item: Option<String>,
}

impl BindingFields {
    /// The dict `parse_review_feedback_binding_fields` returns, in its key order.
    pub fn to_value(&self) -> Value {
        let opt = |s: &Option<String>| s.clone().map_or(Value::Null, Value::String);
        let mut m = serde_json::Map::new();
        m.insert("status".into(), opt(&self.status));
        m.insert("reviewed_bundle_id".into(), opt(&self.reviewed_bundle_id));
        m.insert(
            "reviewed_base_commit".into(),
            opt(&self.reviewed_base_commit),
        );
        m.insert("work_item".into(), opt(&self.work_item));
        Value::Object(m)
    }
}

pub fn parse_review_feedback_binding_fields(content: &str) -> BindingFields {
    BindingFields {
        status: match_status(content),
        reviewed_bundle_id: match_hex_field(content, "Reviewed bundle ID:", 64),
        reviewed_base_commit: match_hex_field(content, "Reviewed base commit:", 40),
        work_item: match_word_field(content, "Work item:"),
    }
}

/// `_FEEDBACK_FIELD_LINE_RE.match(line)`.
fn is_field_line(line: &str) -> bool {
    let s = after_bullet(skip_blank(line));
    let s = s.strip_prefix('`').unwrap_or(s);
    let mut it = s.chars();
    if !it.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    let rest = it
        .as_str()
        .trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_' || is_blank(c));
    let rest = rest.strip_prefix('`').unwrap_or(rest);
    let Some(rest) = rest.strip_prefix(':') else {
        return false;
    };
    skip_blank(rest)
        .chars()
        .next()
        .is_some_and(|c| !is_space(c))
}

/// `feedback_header_block(content)`: every line before the first `## ` heading that follows a
/// field line.
pub fn feedback_header_block(content: &str) -> &str {
    let mut seen_field = false;
    let mut offset = 0;
    for line in splitlines(content, true) {
        if line.starts_with("## ") && seen_field {
            return &content[..offset];
        }
        if is_field_line(line) {
            seen_field = true;
        }
        offset += line.len();
    }
    content
}

/// `_FEEDBACK_REVIEW_CONTENT_ID_RE` on one line: the 64 hex digits, as written.
fn review_content_id_in_line(line: &str) -> Option<String> {
    let s = after_bullet(skip_blank(line));
    let with_reviewed = ci_word_then_blanks(s, "Reviewed");
    [with_reviewed, Some(s)]
        .into_iter()
        .flatten()
        .find_map(review_content_id_tail)
}

fn review_content_id_tail(s: &str) -> Option<String> {
    let after_name = {
        // `?review_content_id`?
        let t = s.strip_prefix('`').unwrap_or(s);
        ci_prefix(t, "review_content_id").map(|r| r.strip_prefix('`').unwrap_or(r))
    }
    .or_else(|| {
        // review[ \t]+content[ \t]+ID
        let r = ci_word_then_blanks(s, "review")?;
        let r = ci_word_then_blanks(r, "content")?;
        ci_prefix(r, "ID")
    })?;
    let rest = skip_blank(after_name.strip_prefix(':')?);
    let rest = rest.strip_prefix('`').unwrap_or(rest);
    let (hex, tail) = hex_run(rest, 64, true)?;
    let tail = tail.strip_prefix('`').unwrap_or(tail);
    skip_blank(tail)
        .is_empty()
        .then(|| hex.to_ascii_lowercase())
}

/// `parse_feedback_review_content_id(content)`: the one distinct value the header states.
pub fn parse_feedback_review_content_id(content: &str) -> Option<String> {
    let header = feedback_header_block(content);
    let values: BTreeSet<String> = header
        .split('\n')
        .filter_map(review_content_id_in_line)
        .collect();
    single(values)
}

fn single(values: BTreeSet<String>) -> Option<String> {
    if values.len() == 1 {
        values.into_iter().next()
    } else {
        None
    }
}

/// `` `?Reviewer model:`?[ \t]*(\S.*?)[ \t]*$ `` on one line.
fn reviewer_model_in_line(line: &str) -> Option<String> {
    let s = after_bullet(skip_blank(line));
    let s = s.strip_prefix('`').unwrap_or(s);
    let r = ci_prefix(s, "Reviewer model:")?;
    let ticked = r.strip_prefix('`');
    [ticked, Some(r)].into_iter().flatten().find_map(|o| {
        let t = skip_blank(o);
        t.chars()
            .next()
            .is_some_and(|c| !is_space(c))
            .then(|| t.trim_end_matches(is_blank).to_string())
    })
}

/// `parse_feedback_reviewer_model(content)`: header only, trimmed, one distinct value.
pub fn parse_feedback_reviewer_model(content: &str) -> Option<String> {
    let header = feedback_header_block(content);
    let values: BTreeSet<String> = header
        .split('\n')
        .filter_map(reviewer_model_in_line)
        .map(|v| py_strip(&v).to_string())
        .collect();
    single(values)
}

/// `` `?Review scope:`?[ \t]*`?(\S.*?)`?[ \t]*$ `` on one line.
fn review_scope_in_line(line: &str) -> Option<String> {
    let s = after_bullet(skip_blank(line));
    let s = s.strip_prefix('`').unwrap_or(s);
    let r = ci_prefix(s, "Review scope:")?;
    let tail_ok = |t: &str| {
        skip_blank(t).is_empty()
            || t.strip_prefix('`')
                .is_some_and(|u| skip_blank(u).is_empty())
    };
    for o1 in [r.strip_prefix('`'), Some(r)].into_iter().flatten() {
        let u = skip_blank(o1);
        for o2 in [u.strip_prefix('`'), Some(u)].into_iter().flatten() {
            if !o2.chars().next().is_some_and(|c| !is_space(c)) {
                continue;
            }
            // the lazy group ends at the first position whose tail is `?[ \t]*$
            let first = o2.chars().next().map_or(0, char::len_utf8);
            let end = o2
                .char_indices()
                .map(|(i, c)| i + c.len_utf8())
                .find(|&e| e >= first && tail_ok(&o2[e..]))?;
            return Some(o2[..end].to_string());
        }
    }
    None
}

/// `_declared_review_scopes(content)`: every distinct `Review scope:` value, lowercased.
fn declared_review_scopes(content: &str) -> BTreeSet<String> {
    feedback_header_block(content)
        .split('\n')
        .filter_map(review_scope_in_line)
        .map(|v| py_lower(&v))
        .collect()
}

/// `parse_review_scope(content)`: `full` or `changes`, else `None`.
pub fn parse_review_scope(content: &str) -> Option<String> {
    let value = single(declared_review_scopes(content))?;
    matches!(value.as_str(), "full" | "changes").then_some(value)
}

/// `parse_review_feedback_header(content)`: the six verdict fields, `None` when absent.
pub fn parse_review_feedback_header(content: &str) -> Vec<(&'static str, Option<String>)> {
    let fields = parse_review_feedback_binding_fields(content);
    vec![
        ("status", fields.status),
        ("reviewed_bundle_id", fields.reviewed_bundle_id),
        ("reviewed_base_commit", fields.reviewed_base_commit),
        ("work_item", fields.work_item),
        ("reviewer_role", match_word_field(content, "Reviewer role:")),
        (
            "review_content_id",
            parse_feedback_review_content_id(content),
        ),
        ("reviewer_model", parse_feedback_reviewer_model(content)),
    ]
}

/// `_FINDING_ITEM_RE.match(line)`: group 1 of a list item or `### ` heading line.
fn finding_item(line: &str) -> Option<&str> {
    let spaces = line.bytes().take_while(|b| *b == b' ').count().min(3);
    let s = &line[spaces..];
    fn group(t: &str) -> Option<&str> {
        let g = t.trim_end_matches(is_space);
        (!g.is_empty()).then_some(g)
    }
    let mut it = s.chars();
    if let Some('-' | '*') = it.next() {
        let r = it.as_str();
        let t = skip_blank(r);
        if t.len() < r.len() {
            return group(t);
        }
    }
    let digits: usize = s
        .chars()
        .take_while(|c| is_decimal(*c))
        .map(char::len_utf8)
        .sum();
    if digits > 0 {
        let r = &s[digits..];
        if let Some(r2) = r.strip_prefix('.').or_else(|| r.strip_prefix(')')) {
            let t = skip_blank(r2);
            if t.len() < r2.len() {
                return group(t);
            }
        }
    }
    if let Some(r) = s.strip_prefix("###") {
        let t = skip_blank(r);
        if t.len() < r.len() {
            return group(t);
        }
    }
    None
}

/// `re.sub(r"\s+", " ", text)`.
fn collapse_space(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    for ch in text.chars() {
        if is_space(ch) {
            if !in_run {
                out.push(' ');
            }
            in_run = true;
        } else {
            out.push(ch);
            in_run = false;
        }
    }
    out
}

/// `_is_placeholder(text)`: a "none" entry of a findings section.
pub fn is_placeholder(text: &str) -> bool {
    let plain: String = text
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '`'))
        .collect();
    let plain = py_lower(&collapse_space(py_strip(&plain)));
    let known = |p: &str| matches!(p, "none" | "n/a" | "-" | "none identified");
    if known(&plain) {
        return true;
    }
    let plain = plain.trim_matches(is_punct_symbol_space);
    plain.is_empty() || known(plain) || is_no_findings(plain)
}

/// `^no(?: \w+)? findings$` (the text holds no newline).
fn is_no_findings(plain: &str) -> bool {
    match plain.strip_prefix("no") {
        Some(" findings") => true,
        Some(rest) => rest
            .strip_prefix(' ')
            .and_then(|r| r.strip_suffix(" findings"))
            .is_some_and(|w| !w.is_empty() && w.chars().all(is_word)),
        None => false,
    }
}

/// `_section_has_finding(content, heading)`.
pub fn section_has_finding(content: &str, heading: &str) -> bool {
    let wanted = py_lower(heading);
    let mut in_section = false;
    for line in splitlines(content, false) {
        if let Some(title) = line.strip_prefix("## ") {
            in_section = py_lower(py_strip(title)) == wanted;
            continue;
        }
        if in_section && finding_item(line).is_some_and(|text| !is_placeholder(text)) {
            return true;
        }
    }
    false
}

/// One Optional finding of a verdict (`OptionalFinding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalFinding {
    pub key: String,
    pub digest: String,
    pub label: Option<String>,
    pub text: String,
}

/// `_optional_finding_label(first_line)`.
pub fn optional_finding_label(first_line: &str) -> Option<String> {
    let plain: String = first_line
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '`'))
        .collect();
    let plain = py_strip(&plain);
    let bytes = plain.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    // [A-Za-z][A-Za-z0-9]*(?:-[A-Za-z0-9]+)*, maximal (nothing shorter can be followed by a terminator)
    let mut end = 1;
    loop {
        while bytes.get(end).is_some_and(u8::is_ascii_alphanumeric) {
            end += 1;
        }
        if bytes.get(end) == Some(&b'-')
            && bytes.get(end + 1).is_some_and(u8::is_ascii_alphanumeric)
        {
            end += 1;
        } else {
            break;
        }
    }
    let label = &plain[..end];
    if !label.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    let rest = &plain[end..];
    let terminated = |t: &str| {
        let mut it = t.chars();
        match it.next() {
            Some(':' | '.' | ')') => true,
            Some(w) if is_space(w) => {
                matches!(it.next(), Some('\u{2014}' | '\u{2013}' | '-'))
                    && it.next().is_some_and(is_space)
            }
            _ => false,
        }
    };
    let optional = [" remains", " persists"]
        .iter()
        .find_map(|w| rest.strip_prefix(w))
        .is_some_and(terminated);
    (optional || terminated(rest)).then(|| label.to_string())
}

/// `parse_optional_findings(content)`.
pub fn parse_optional_findings(content: &str) -> Vec<OptionalFinding> {
    let mut entries: Vec<(&str, Vec<&str>)> = Vec::new();
    let (mut in_section, mut seen_heading, mut skipping) = (false, false, false);
    let mut indent: Option<usize> = None;
    for line in splitlines(content, false) {
        if let Some(title) = line.strip_prefix("## ") {
            in_section = py_lower(py_strip(title)) == "optional findings";
            continue;
        }
        if !in_section {
            continue;
        }
        let item = finding_item(line);
        let mut starts = false;
        if item.is_some() {
            let stripped = line.trim_start_matches(' ');
            let width = line.chars().count() - stripped.chars().count();
            if stripped.starts_with("###") {
                (starts, seen_heading, indent) = (true, true, None);
            } else if !seen_heading && indent.is_none_or(|i| width <= i) {
                (starts, indent) = (true, Some(width));
            }
        }
        if starts {
            let first = item.unwrap_or_default();
            skipping = is_placeholder(first);
            if !skipping {
                entries.push((first, Vec::new()));
            }
        } else if let (Some(last), false) = (entries.last_mut(), skipping) {
            last.1.push(line);
        }
    }
    let mut ordinals: Vec<(String, usize)> = Vec::new();
    entries
        .into_iter()
        .map(|(first, mut body)| {
            while body.last().is_some_and(|l| py_strip(l).is_empty()) {
                body.pop();
            }
            let joined: Vec<&str> = std::iter::once(first).chain(body.iter().copied()).collect();
            let identity = py_strip(&collapse_space(&joined.join(" "))).to_string();
            let n = match ordinals.iter_mut().find(|(k, _)| *k == identity) {
                Some((_, n)) => {
                    *n += 1;
                    *n
                }
                None => {
                    ordinals.push((identity.clone(), 1));
                    1
                }
            };
            let keyed = if n == 1 {
                identity
            } else {
                format!("{identity}\n@{n}")
            };
            let digest: String = Sha256::digest(keyed.as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            OptionalFinding {
                key: format!("F-{}", &digest[..12]),
                label: optional_finding_label(first),
                text: joined
                    .join("\n")
                    .chars()
                    .take(c::OPTIONAL_FINDING_TEXT_LIMIT as usize)
                    .collect(),
                digest,
            }
        })
        .collect()
}

/// `assert_verdict_well_formed(content)`: `MalformedVerdictError` when the verdict contradicts
/// its own severity sections or its declared review scope.
pub fn assert_verdict_well_formed(content: &str) -> Fallible<()> {
    let status = parse_review_feedback_binding_fields(content).status;
    let status = status.as_deref();
    let blocking = section_has_finding(content, "Blocking findings");
    let bad = |m: &str| Err(err("MalformedVerdictError", m));
    if status == Some("REVISE") && !blocking && !section_has_finding(content, "Important findings")
    {
        return bad(
            "the verdict is Status: REVISE but names no Blocking or Important finding -- a round \
             with only Optional findings is an APPROVE. Reissue it as APPROVE with the findings \
             under 'Optional findings', or as REVISE with the finding that requires a change \
             moved to Blocking or Important. Nothing was written",
        );
    }
    if status == Some("APPROVE") && blocking {
        return bad(
            "the verdict is Status: APPROVE but lists a Blocking finding -- an approval cannot \
             contradict itself. Reissue it as REVISE, or remove the finding. Nothing was written",
        );
    }
    let scopes = declared_review_scopes(content);
    let scope_ok = scopes.is_empty()
        || (scopes.len() == 1 && scopes.iter().all(|s| s == "full" || s == "changes"));
    if status == Some("APPROVE") && !scope_ok {
        return bad(
            "the verdict is Status: APPROVE but its header declares a conflicting or unrecognised \
             Review scope -- state exactly one 'Review scope: full' line (or none) and reissue \
             it. Nothing was written",
        );
    }
    if status == Some("APPROVE") && parse_review_scope(content).as_deref() == Some("changes") {
        return bad(
            "the verdict is Status: APPROVE with 'Review scope: changes' -- every APPROVE is a \
             full review of the whole bundle. Review the whole bundle and reissue it with \
             'Review scope: full' (or no Review scope line), or reissue it as REVISE. Nothing was \
             written",
        );
    }
    Ok(())
}

/// `assert_manual_feedback_names_work_item(content, work_item_id=...)`.
pub fn assert_manual_feedback_names_work_item(content: &str, work_item_id: &str) -> Fallible<()> {
    match parse_review_feedback_binding_fields(content).work_item {
        Some(named) if named != work_item_id => Err(err(
            "ManualFeedbackForeignWorkItemError",
            format!(
                "the pasted feedback names work item {}, not {} -- refusing to record another \
                 item's verdict",
                py_repr_str(&named),
                py_repr_str(work_item_id)
            ),
        )),
        _ => Ok(()),
    }
}

/// `assert_feedback_matches_bundle(feedback_fields, bundle_id=, base_commit=, work_item_id=)`;
/// `feedback_fields` is the mapping `parse_review_feedback_header` returns.
pub fn assert_feedback_matches_bundle(
    feedback_fields: &Value,
    bundle_id: &str,
    base_commit: &str,
    work_item_id: &str,
) -> Fallible<()> {
    assert_feedback_matches_bundle_value(
        feedback_fields,
        bundle_id,
        &Value::String(base_commit.to_string()),
        work_item_id,
    )
}

/// [`assert_feedback_matches_bundle`] with `base_commit` as decoded (a work item's
/// `base_commit`, any JSON value): compared with Python's `!=`, quoted with `repr()`.
pub fn assert_feedback_matches_bundle_value(
    feedback_fields: &Value,
    bundle_id: &str,
    base_commit: &Value,
    work_item_id: &str,
) -> Fallible<()> {
    let get = |k: &str| feedback_fields.get(k).filter(|v| !v.is_null());
    for key in ["reviewed_bundle_id", "reviewed_base_commit", "work_item"] {
        if get(key).is_none() {
            return Err(err("MissingFeedbackBindingFieldError", key));
        }
    }
    let shown = |k: &str| py_repr_value(get(k).unwrap_or(&Value::Null));
    let differs = |k: &str, want: &Value| !get(k).is_some_and(|v| crate::pyfmt::py_eq(v, want));
    let mismatch = |m: String| Err(err("FeedbackBundleMismatchError", m));
    if differs("reviewed_bundle_id", &Value::String(bundle_id.to_string())) {
        return mismatch(format!(
            "feedback reviewed bundle_id {}, current bundle_id is {}",
            shown("reviewed_bundle_id"),
            py_repr_str(bundle_id)
        ));
    }
    if differs("reviewed_base_commit", base_commit) {
        return mismatch(format!(
            "feedback reviewed base commit {}, current base commit is {}",
            shown("reviewed_base_commit"),
            py_repr_value(base_commit)
        ));
    }
    if differs("work_item", &Value::String(work_item_id.to_string())) {
        return mismatch(format!(
            "feedback names work item {}, expected {}",
            shown("work_item"),
            py_repr_str(work_item_id)
        ));
    }
    Ok(())
}

/// `assert_feedback_not_owned_by_other_work_item(existing_content, work_item_id=, state=)`.
pub fn assert_feedback_not_owned_by_other_work_item(
    existing_content: Option<&str>,
    work_item_id: &str,
    state: Option<&Value>,
) -> Fallible<()> {
    let Some(content) = existing_content else {
        return Ok(());
    };
    let Some(owner_id) = parse_review_feedback_binding_fields(content)
        .work_item
        .filter(|w| w != work_item_id)
    else {
        return Ok(());
    };
    if let Some(state) = state {
        let attr_error = |v: &Value| {
            WorkflowError::builtin(
                "AttributeError",
                format!("'{}' object has no attribute 'get'", py_type_name(v)),
            )
        };
        let Value::Object(state) = state else {
            return Err(attr_error(state));
        };
        let empty = Value::Object(serde_json::Map::new());
        let work_items = state.get("work_items").unwrap_or(&empty);
        let Value::Object(work_items) = work_items else {
            return Err(attr_error(work_items));
        };
        let writer = work_items.get(work_item_id);
        let owner = work_items.get(owner_id.as_str());
        let writer_is_legacy =
            !writer.is_some_and(|w| w.is_object() && w.get("feedback_layout").is_some());
        if let (true, Some(owner @ Value::Object(_))) = (writer_is_legacy, owner) {
            match owner.get("phase") {
                Some(p @ (Value::Array(_) | Value::Object(_))) => {
                    let t = py_type_name(p);
                    return Err(WorkflowError::builtin(
                        "TypeError",
                        format!("cannot use '{t}' as a set element (unhashable type: '{t}')"),
                    ));
                }
                Some(Value::String(p))
                    if c::FEEDBACK_OWNER_TERMINAL_PHASES.contains(&p.as_str()) =>
                {
                    return Ok(())
                }
                _ => {}
            }
        }
    }
    Err(err(
        "FeedbackOwnedByOtherWorkItemError",
        format!(
            "existing feedback at this path belongs to work item {}, not {} -- refusing to overwrite",
            py_repr_str(&owner_id),
            py_repr_str(work_item_id)
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn binding_fields_follow_the_multiline_regexes() {
        let f = parse_review_feedback_binding_fields(&format!(
            "Work item: wi-1\nStatus:\n  APPROVE \nReviewed bundle ID: {HEX}\n"
        ));
        // `\s*` crosses the newline: the verb on the next line is still the status
        assert_eq!(f.status.as_deref(), Some("APPROVE"));
        assert_eq!(f.work_item.as_deref(), Some("wi-1"));
        assert_eq!(f.reviewed_bundle_id.as_deref(), Some(HEX));
        let g = parse_review_feedback_binding_fields("Status:\n\nAPPROVE\n");
        assert_eq!(g.status.as_deref(), Some("APPROVE"));
    }

    #[test]
    fn header_only_fields_ignore_the_body() {
        let doc = format!(
            "Status: APPROVE\nreview_content_id: {HEX}\n\n## Findings\nreview_content_id: {}\n",
            "f".repeat(64)
        );
        assert_eq!(parse_feedback_review_content_id(&doc).as_deref(), Some(HEX));
        assert_eq!(
            feedback_header_block(&doc),
            format!("Status: APPROVE\nreview_content_id: {HEX}\n\n")
        );
        let crlf = format!("review_content_id: {HEX}\r\n");
        assert_eq!(
            parse_feedback_review_content_id(&crlf),
            None,
            "`$` does not match before \\r"
        );
    }

    #[test]
    fn ignorecase_folds_the_python_equivalents() {
        let line = format!("revıew_content_id: {HEX}");
        assert_eq!(
            parse_feedback_review_content_id(&line).as_deref(),
            Some(HEX)
        );
        assert_eq!(
            parse_review_scope("Revıew ſcope: FULL").as_deref(),
            Some("full")
        );
    }

    #[test]
    fn optional_findings_key_by_digest_and_ordinal() {
        // digests computed by Python
        let found = parse_optional_findings("## Optional findings\n- A1: one\n- A1: one\n");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].key, "F-d6e80024dc1f");
        assert_eq!(found[1].key, "F-dee55db918e3");
        assert_eq!(found[0].label.as_deref(), Some("A1"));
        assert_eq!(found[1].text, "A1: one");
    }

    #[test]
    fn placeholders_and_labels() {
        assert!(is_placeholder("**None identified**"));
        assert!(is_placeholder("no other findings"));
        assert!(is_placeholder("\u{2014} \u{2026}"));
        assert!(!is_placeholder("real finding"));
        assert_eq!(
            optional_finding_label("F-3 \u{2014} x").as_deref(),
            Some("F-3")
        );
        assert_eq!(optional_finding_label("Note: no digit"), None);
    }

    #[test]
    fn verdicts_contradicting_themselves_are_refused() {
        let e = assert_verdict_well_formed("Status: APPROVE\n## Blocking findings\n- bad\n")
            .unwrap_err();
        assert_eq!(e.class(), "MalformedVerdictError");
        assert!(assert_verdict_well_formed("Status: BLOCK\n## Blocking findings\n- bad\n").is_ok());
    }
}
