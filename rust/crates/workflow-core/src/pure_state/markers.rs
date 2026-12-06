//! The review-material-lifecycle marker and the Markdown unit parser of `workflow_state.py`
//! (`D-Review-Material-Lifecycle`, lines 19713 to 20009, slice 5i): `render_marker`,
//! `parse_marker`, the heading-delimited `MarkdownUnit`, its classification, the marker-presence
//! checks, the narrative-content check and the marking pass.
//!
//! The patterns are matched by hand over code points (`rescan`): the marker pattern
//! `<!--\s*review-material-lifecycle:\s*(CURRENT|HISTORICAL)\s*-->`, the heading pattern
//! `^(#{1,6})\s+(.*)$` and the narrative pattern (under `re.IGNORECASE`). `str.splitlines`,
//! `str.strip` and `str.lstrip` are Python's (`pyfmt`). A `text` that is not a `str` is the caller's
//! to refuse with Python's exception ([`need_method`], [`need_regex_text`]).

use std::rc::Rc;

use serde_json::Value;

use super::rescan::{boundary, finditer, lit, lit_ci, run, slice, spaces};
use crate::errors::WorkflowError;
use crate::pyfmt::ops::py_iter;
use crate::pyfmt::{
    is_decimal, is_space, py_repr_list, py_repr_value, py_strip, py_type_name, splitlines,
};

/// `REVIEW_MATERIAL_LIFECYCLE_STATES`.
pub const STATES: [&str; 2] = ["CURRENT", "HISTORICAL"];

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// The `str` a method is called on: any other type is
/// `AttributeError: '<type>' object has no attribute '<method>'`.
pub fn need_method<'a>(value: &'a Value, method: &str) -> Result<&'a str, WorkflowError> {
    match value {
        Value::String(s) => Ok(s),
        other => Err(builtin(
            "AttributeError",
            format!(
                "'{}' object has no attribute '{method}'",
                py_type_name(other)
            ),
        )),
    }
}

/// The `str` a compiled pattern's `finditer`, `findall`, `search` or `sub` is applied to: any
/// other type is `TypeError: expected string or bytes-like object, got '<type>'`.
pub fn need_regex_text(value: &Value) -> Result<&str, WorkflowError> {
    match value {
        Value::String(s) => Ok(s),
        other => Err(builtin(
            "TypeError",
            format!(
                "expected string or bytes-like object, got '{}'",
                py_type_name(other)
            ),
        )),
    }
}

/// `render_marker(state)` (line 19713).
pub fn render_marker(state: &Value) -> Result<String, WorkflowError> {
    match state {
        Value::String(s) if STATES.contains(&s.as_str()) => {
            Ok(format!("<!-- review-material-lifecycle: {s} -->"))
        }
        other => {
            let states = py_repr_list(&STATES.map(String::from));
            Err(builtin(
                "ValueError",
                format!(
                    "render_marker: state must be one of ({}), got {}",
                    // a one-element tuple prints with a trailing comma; this one has two
                    states.trim_start_matches('[').trim_end_matches(']'),
                    py_repr_value(other)
                ),
            ))
        }
    }
}

/// The marker pattern at `i`: `(end, state)`.
fn marker_at(cs: &[char], i: usize) -> Option<(usize, &'static str)> {
    let j = lit(cs, i, "<!--")?;
    let j = lit(cs, spaces(cs, j), "review-material-lifecycle:")?;
    let j = spaces(cs, j);
    let (j, state) = match lit(cs, j, "CURRENT") {
        Some(e) => (e, "CURRENT"),
        None => (lit(cs, j, "HISTORICAL")?, "HISTORICAL"),
    };
    let end = lit(cs, spaces(cs, j), "-->")?;
    Some((end, state))
}

/// `parse_marker(text)` (line 19731): the state of the one marker in `text`, `None` for none
/// or more than one (`findall` counts non-overlapping matches).
pub fn parse_marker(text: &str) -> Option<&'static str> {
    let cs: Vec<char> = text.chars().collect();
    let mut states = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        match marker_at(&cs, i) {
            Some((end, state)) => {
                states.push(state);
                i = end;
            }
            None => i += 1,
        }
    }
    match states.as_slice() {
        [one] => Some(one),
        _ => None,
    }
}

/// A name of `find_named_top_level_units` with the unit it resolved to.
pub type NamedUnit = (String, Option<Rc<MarkdownUnit>>);

/// `MarkdownUnit` (line 19764). `children` are the units whose heading nests directly below this
/// one, shared with the flat list of `parse_markdown_units`.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkdownUnit {
    pub level: usize,
    pub heading: String,
    pub own_text: String,
    pub full_text: String,
    pub start_line: usize,
    pub children: Vec<Rc<MarkdownUnit>>,
}

/// `_MARKDOWN_HEADING_RE.match(line.rstrip("\n"))`: `(level, group 2)`.
fn heading_of(line: &str) -> Option<(usize, String)> {
    let line = line.trim_end_matches('\n');
    let cs: Vec<char> = line.chars().collect();
    let hashes = run(&cs, 0, |c| c == '#');
    // `#{1,6}` then `\s+`: a run of seven or more `#` never has a space after its sixth
    if !(1..=6).contains(&hashes) || !cs.get(hashes).is_some_and(|c| is_space(*c)) {
        return None;
    }
    let rest = spaces(&cs, hashes);
    Some((hashes, cs[rest..].iter().collect()))
}

/// `parse_markdown_units(text)` (line 19784): every heading-delimited unit, in document order.
pub fn parse_markdown_units(text: &str) -> Vec<Rc<MarkdownUnit>> {
    let lines = splitlines(text, true);
    let mut headings: Vec<(usize, usize, String)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if let Some((level, heading)) = heading_of(line) {
            headings.push((i, level, py_strip(&heading).to_owned()));
        }
    }
    // the parent of each unit, by the heading-nesting stack
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); headings.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (idx, (_, level, _)) in headings.iter().enumerate() {
        while stack.last().is_some_and(|&top| headings[top].1 >= *level) {
            stack.pop();
        }
        if let Some(&parent) = stack.last() {
            children[parent].push(idx);
        }
        stack.push(idx);
    }
    let mut built: Vec<Option<Rc<MarkdownUnit>>> = vec![None; headings.len()];
    // children come after their parent, so building from the end has them ready
    for idx in (0..headings.len()).rev() {
        let (line_i, level, heading) = &headings[idx];
        let own_end = headings.get(idx + 1).map_or(lines.len(), |h| h.0);
        let full_end = headings[idx + 1..]
            .iter()
            .find(|(_, later_level, _)| later_level <= level)
            .map_or(lines.len(), |h| h.0);
        built[idx] = Some(Rc::new(MarkdownUnit {
            level: *level,
            heading: heading.clone(),
            own_text: lines[line_i + 1..own_end].concat(),
            full_text: lines[*line_i..full_end].concat(),
            start_line: *line_i,
            children: children[idx]
                .iter()
                .map(|&c| {
                    built[c]
                        .clone()
                        .expect("a child is built before its parent")
                })
                .collect(),
        }));
    }
    built.into_iter().flatten().collect()
}

/// `document_level_unit(text)` (line 19828).
pub fn document_level_unit(text: &str) -> MarkdownUnit {
    let units = parse_markdown_units(text);
    let Some(top_level) = units.iter().map(|u| u.level).min() else {
        return MarkdownUnit {
            level: 0,
            heading: "(document)".to_owned(),
            own_text: text.to_owned(),
            full_text: text.to_owned(),
            start_line: 0,
            children: Vec::new(),
        };
    };
    let roots: Vec<Rc<MarkdownUnit>> = units
        .iter()
        .filter(|u| u.level == top_level)
        .cloned()
        .collect();
    if let [only] = roots.as_slice() {
        return MarkdownUnit {
            level: 0,
            heading: "(document)".to_owned(),
            own_text: only.own_text.clone(),
            full_text: text.to_owned(),
            start_line: 0,
            children: only.children.clone(),
        };
    }
    let lines = splitlines(text, true);
    MarkdownUnit {
        level: 0,
        heading: "(document)".to_owned(),
        own_text: lines[..units[0].start_line].concat(),
        full_text: text.to_owned(),
        start_line: 0,
        children: roots,
    }
}

/// `_first_nonblank_line(text)` (line 19860).
pub fn first_nonblank_line(text: &str) -> String {
    splitlines(text, false)
        .into_iter()
        .find(|line| !py_strip(line).is_empty())
        .unwrap_or("")
        .to_owned()
}

/// `unit_state(unit)` (line 19867): `(state, explicit)`.
pub fn unit_state(unit: &MarkdownUnit) -> (&'static str, bool) {
    match parse_marker(&first_nonblank_line(&unit.own_text)) {
        Some(state) => (state, true),
        None => ("CURRENT", false),
    }
}

/// `find_named_top_level_units(units, names)` (line 19892): each distinct name, in first-seen
/// order, with the first unit whose heading starts with the name stripped of its leading `#`s.
/// `names` is any decoded value: a non-iterable is `TypeError`, a member that is not a `str`
/// `AttributeError` (`lstrip`).
pub fn find_named_top_level_units(
    units: &[Rc<MarkdownUnit>],
    names: &Value,
) -> Result<Vec<NamedUnit>, WorkflowError> {
    let names = py_iter(names)?;
    let mut listed: Vec<(String, String)> = Vec::new();
    for name in &names {
        let text = need_method(name, "lstrip")?;
        listed.push((
            text.to_owned(),
            py_strip(text.trim_start_matches('#')).to_owned(),
        ));
    }
    let mut result: Vec<NamedUnit> = Vec::new();
    for (name, _) in &listed {
        if !result.iter().any(|(k, _)| k == name) {
            result.push((name.clone(), None));
        }
    }
    for unit in units {
        for (name, stripped) in &listed {
            let slot = result
                .iter_mut()
                .find(|(k, _)| k == name)
                .expect("every name has a slot");
            if slot.1.is_none() && unit.heading.starts_with(stripped.as_str()) {
                slot.1 = Some(Rc::clone(unit));
            }
        }
    }
    Ok(result)
}

/// `check_marker_presence_whole_document(text)` (line 19913).
pub fn check_marker_presence_whole_document(text: &str) -> bool {
    unit_state(&document_level_unit(text)).1
}

/// `check_marker_presence_plan_sections(text, section_names)` (line 19923): the names with no
/// explicit marker of their own.
pub fn check_marker_presence_plan_sections(
    text: &str,
    section_names: &Value,
) -> Result<Vec<String>, WorkflowError> {
    let units = parse_markdown_units(text);
    let resolved = find_named_top_level_units(&units, section_names)?;
    Ok(resolved
        .into_iter()
        .filter(|(_, unit)| !unit.as_ref().is_some_and(|u| unit_state(u).1))
        .map(|(name, _)| name)
        .collect())
}

/// The `_FORBIDDEN_NARRATIVE_RE` branch at `i`:
/// `\b(?:corrected|revised|narrowed|widened|reassigned|added)\b[^.\n]{0,120}\brevision\s+\d+\b
/// [^.\n]{0,160}\bfinding\b` under `re.IGNORECASE`; the end of the match.
fn narrative_at(cs: &[char], i: usize) -> Option<usize> {
    if !boundary(cs, i) {
        return None;
    }
    const WORDS: [&str; 6] = [
        "corrected",
        "revised",
        "narrowed",
        "widened",
        "reassigned",
        "added",
    ];
    for word in WORDS {
        let Some(after_word) = lit_ci(cs, i, word) else {
            continue;
        };
        if !boundary(cs, after_word) {
            continue;
        }
        // `[^.\n]{0,120}` greedy: the longest run first, then shorter
        let longest = run(cs, after_word, |c| c != '.' && c != '\n').min(after_word + 120);
        for gap_end in (after_word..=longest).rev() {
            let Some(number_end) = revision_number_at(cs, gap_end) else {
                continue;
            };
            let longest = run(cs, number_end, |c| c != '.' && c != '\n').min(number_end + 160);
            for gap_end in (number_end..=longest).rev() {
                if boundary(cs, gap_end) {
                    if let Some(end) = lit_ci(cs, gap_end, "finding") {
                        if boundary(cs, end) {
                            return Some(end);
                        }
                    }
                }
            }
        }
    }
    None
}

/// `\brevision\s+\d+\b` under `re.IGNORECASE` at `i`; the end of the match.
fn revision_number_at(cs: &[char], i: usize) -> Option<usize> {
    if !boundary(cs, i) {
        return None;
    }
    let j = lit_ci(cs, i, "revision")?;
    let k = run(cs, j, is_space);
    if k == j {
        return None;
    }
    let digits_end = run(cs, k, is_decimal);
    // `\d+\b`: giving a digit back leaves two word characters side by side, no boundary
    (digits_end > k && boundary(cs, digits_end)).then_some(digits_end)
}

/// `find_forbidden_narrative(text)` (line 19950): every match of the narrative pattern.
pub fn find_forbidden_narrative(text: &str) -> Vec<String> {
    let cs: Vec<char> = text.chars().collect();
    finditer(&cs, narrative_at)
        .into_iter()
        .map(|(a, b)| slice(&cs, a, b))
        .collect()
}

/// `check_narrative_content(unit)` (line 19959).
pub fn check_narrative_content(unit: &MarkdownUnit) -> Vec<String> {
    let (state, explicit) = unit_state(unit);
    if !(explicit && state == "CURRENT") {
        return Vec::new();
    }
    let mut findings = find_forbidden_narrative(&unit.own_text);
    fn walk(unit: &MarkdownUnit, findings: &mut Vec<String>) {
        for child in &unit.children {
            if unit_state(child).1 {
                continue;
            }
            findings.extend(find_forbidden_narrative(&child.own_text));
            walk(child, findings);
        }
    }
    walk(unit, &mut findings);
    findings
}

/// `mark_missing_units_current(text, section_names)` (line 19986).
pub fn mark_missing_units_current(
    text: &str,
    section_names: &Value,
) -> Result<String, WorkflowError> {
    let mut lines: Vec<String> = splitlines(text, true)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let units = parse_markdown_units(text);
    let resolved = find_named_top_level_units(&units, section_names)?;
    let mut insertions: Vec<usize> = Vec::new();
    for (_, unit) in &resolved {
        let Some(unit) = unit else { continue };
        if unit_state(unit).1 {
            continue;
        }
        insertions.push(unit.start_line);
    }
    // `sorted(insertions, key=lambda t: -t[0])` is stable: the later lines first, ties in order
    let mut order: Vec<usize> = (0..insertions.len()).collect();
    order.sort_by_key(|&k| std::cmp::Reverse(insertions[k]));
    let marker = format!(
        "\n{}\n",
        render_marker(&Value::String("CURRENT".to_owned()))?
    );
    for k in order {
        lines.insert(insertions[k] + 1, marker.clone());
    }
    Ok(lines.concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CUR: &str = "<!-- review-material-lifecycle: CURRENT -->";
    const HIST: &str = "<!-- review-material-lifecycle: HISTORICAL -->";

    // Expected values below were produced by the installed `workflow_state.py` on CPython 3.14.

    #[test]
    fn render_and_parse_round_trip() {
        assert_eq!(render_marker(&json!("CURRENT")).unwrap(), CUR);
        let err = render_marker(&json!("WEIRD")).unwrap_err();
        assert_eq!(
            err.message(),
            "render_marker: state must be one of ('CURRENT', 'HISTORICAL'), got 'WEIRD'"
        );
        assert_eq!(parse_marker(HIST), Some("HISTORICAL"));
        assert_eq!(
            parse_marker("<!--\t review-material-lifecycle:\u{a0}HISTORICAL\u{3000}-->"),
            Some("HISTORICAL")
        );
        assert_eq!(parse_marker(&format!("{CUR}{HIST}")), None);
        assert_eq!(
            parse_marker("<!-- review-material-lifecycle: HISTORICALLY -->"),
            None
        );
    }

    #[test]
    fn units_nest_by_heading_level() {
        let text = format!("# T\n\n{CUR}\n\n## A\n\n{HIST}\n\nold\n\n### A1\n\nx\n");
        let units = parse_markdown_units(&text);
        assert_eq!(units.len(), 3);
        assert_eq!(units[1].own_text, format!("\n{HIST}\n\nold\n\n"));
        assert_eq!(units[1].start_line, 4);
        assert_eq!(units[1].children.len(), 1);
        assert_eq!(unit_state(&units[1]), ("HISTORICAL", true));
        assert_eq!(unit_state(&units[2]), ("CURRENT", false));
        let doc = document_level_unit(&text);
        assert_eq!(doc.own_text, format!("\n{CUR}\n\n"));
        assert_eq!(doc.children.len(), 1);
        assert!(check_marker_presence_whole_document(&text));
    }

    #[test]
    fn headings_follow_the_re_pattern() {
        assert_eq!(heading_of("#\u{b}").map(|h| h.0), Some(1));
        assert!(heading_of("#\n").is_none());
        assert!(heading_of("####### seven").is_none());
        assert_eq!(heading_of("###### six").map(|h| h.0), Some(6));
        assert!(heading_of("#NoSpace").is_none());
    }

    #[test]
    fn narrative_pattern_reads_unicode_case_folding() {
        let text = "Revised at revision 3 for finding F. added   revision 12 FINDING";
        assert_eq!(
            find_forbidden_narrative(text),
            vec![
                "Revised at revision 3 for finding".to_owned(),
                "added   revision 12 FINDING".to_owned()
            ]
        );
        // KELVIN SIGN folds to `k`, the dotless i to `i`; a digit run needs a word boundary
        assert!(find_forbidden_narrative("revised revision 5 f\u{131}nding").len() == 1);
        assert!(find_forbidden_narrative("revised revision 5a finding").is_empty());
    }

    #[test]
    fn the_marking_pass_inserts_after_the_heading() {
        let names = json!(["### D-A", "### D-B"]);
        let marked = mark_missing_units_current("### D-A\n\nx\n### D-B\ny", &names).unwrap();
        assert_eq!(
            marked,
            format!("### D-A\n\n{CUR}\n\nx\n### D-B\n\n{CUR}\ny")
        );
        assert_eq!(mark_missing_units_current(&marked, &names).unwrap(), marked);
        let err = find_named_top_level_units(&[], &json!([5])).unwrap_err();
        assert_eq!(err.message(), "'int' object has no attribute 'lstrip'");
    }
}
