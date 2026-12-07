//! The two document sweeps of `workflow_state.py` (slice 5i): the governing-version enumeration
//! sweep (lines 20009 to 20160) and the `enter_applying_review_feedback` version-claim sweep
//! (lines 20160 to 20290), with the historical spans they exempt.
//!
//! Every pattern is matched by hand over code points (`rescan`), in the order `re` tries its
//! branches: the two enumeration forms, the bare-`"2.1"` form and the plan-review context
//! (under `re.IGNORECASE`), the negation cue, and the five absolute cues. Offsets, the 200 and 300
//! character windows and `Match.start()` are code-point counts, as in Python.

use serde_json::Value;

use super::markers::{
    need_method, need_regex_text, parse_markdown_units, unit_state, MarkdownUnit,
};
use super::rescan::{boundary, finditer, lit, lit_ci, run, slice, spaces, MatchAt};
use crate::constants::{
    _APPLYING_REVIEW_FEEDBACK_CONTEXT_WINDOW, _APPLYING_REVIEW_FEEDBACK_QUALIFIER_CUES,
    _APPLYING_REVIEW_FEEDBACK_REFERENCE_CUE, _CONTEXT_WINDOW, WHOLE_DOCUMENT_ALLOWLIST,
};
use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_in, py_items};
use crate::pyfmt::{is_space, py_lower, py_strip, py_type_name, splitlines};

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// `GoverningVersionSweepFinding` (line 20049).
#[derive(Debug, Clone, PartialEq)]
pub struct GoverningVersionFinding {
    pub path: String,
    pub offset: usize,
    pub line: usize,
    pub form: &'static str,
    pub snippet: String,
}

/// `ApplyingReviewFeedbackVersionClaimFinding` (line 20227). `path` is whatever the caller gave.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionClaimFinding {
    pub path: Value,
    pub offset: usize,
    pub line: usize,
    pub snippet: String,
}

/// `_line_number_at(text, offset)` (line 20069): `text.count("\n", 0, offset) + 1`. `offset` is
/// any decoded value: `None` is the end, a `bool` or an `int` a slice bound (negative counts from
/// the end, out of range clamps), anything else `TypeError`.
pub fn line_number_at(text: &Value, offset: &Value) -> Result<usize, WorkflowError> {
    // `list` has a `count` method of its own, which takes one argument (`text.count("\n", 0, offset)`)
    if text.is_array() {
        return Err(builtin(
            "TypeError",
            "list.count() takes exactly one argument (3 given)",
        ));
    }
    let text = need_method(text, "count")?;
    let cs: Vec<char> = text.chars().collect();
    let end = match offset {
        Value::Null => cs.len(),
        Value::Bool(b) => usize::from(*b).min(cs.len()),
        other => {
            let Some((negative, digits)) = crate::pyfmt::py_int(other) else {
                return Err(builtin(
                    "TypeError",
                    "slice indices must be integers or None or have an __index__ method",
                ));
            };
            // a magnitude of more than 18 digits is beyond any text
            let magnitude: usize = if digits.len() > 18 {
                usize::MAX
            } else {
                digits.parse().unwrap_or(usize::MAX)
            };
            if negative {
                cs.len().saturating_sub(magnitude)
            } else {
                magnitude.min(cs.len())
            }
        }
    };
    Ok(count_newlines(&cs, end) + 1)
}

fn count_newlines(cs: &[char], end: usize) -> usize {
    cs[..end.min(cs.len())]
        .iter()
        .filter(|c| **c == '\n')
        .count()
}

/// `_is_allowlisted_occurrence(text, offset, historical_spans)` (line 20073): the text is not
/// read. The spans are the pairs `_historical_spans` builds.
pub fn is_allowlisted_occurrence(offset: i64, historical_spans: &[(i64, i64)]) -> bool {
    historical_spans
        .iter()
        .any(|&(start, end)| start <= offset && offset < end)
}

/// `_historical_spans(text)` (line 20077): the span of each explicit `HISTORICAL` unit, its
/// heading line plus its own text, in code points.
pub fn historical_spans(text: &str) -> Vec<(usize, usize)> {
    let lines = splitlines(text, true);
    let mut line_offsets = vec![0usize];
    for line in &lines {
        line_offsets.push(line_offsets[line_offsets.len() - 1] + line.chars().count());
    }
    let mut spans = Vec::new();
    for unit in parse_markdown_units(text) {
        let (state, explicit) = unit_state(&unit);
        if explicit && state == "HISTORICAL" {
            spans.push(span_of(&unit, &line_offsets, text));
        }
    }
    spans
}

fn span_of(unit: &MarkdownUnit, line_offsets: &[usize], text: &str) -> (usize, usize) {
    let heading_start = line_offsets[unit.start_line];
    let own_text_start = line_offsets
        .get(unit.start_line + 1)
        .copied()
        .unwrap_or_else(|| text.chars().count());
    (
        heading_start,
        own_text_start + unit.own_text.chars().count(),
    )
}

/// `os.path.basename(path)`: a non-`str` is `TypeError`.
fn basename(path: &Value) -> Result<&str, WorkflowError> {
    match path {
        Value::String(s) => Ok(s.rsplit('/').next().unwrap_or(s)),
        other => Err(builtin(
            "TypeError",
            format!(
                "expected str, bytes or os.PathLike object, not {}",
                py_type_name(other)
            ),
        )),
    }
}

/// `_EXHAUSTIVE_ENUMERATION_RE` at `i`: `"1"\s*(?:,|/|\band\b|\bor\b)\s*"2\.1"` or the same with
/// the two versions swapped; the end of the match.
fn enumeration_at(cs: &[char], i: usize) -> Option<usize> {
    for (first, second) in [("\"1\"", "\"2.1\""), ("\"2.1\"", "\"1\"")] {
        let Some(j) = lit(cs, i, first) else { continue };
        let j = spaces(cs, j);
        let after_separator = if let Some(e) = lit(cs, j, ",").or_else(|| lit(cs, j, "/")) {
            Some(e)
        } else {
            ["and", "or"].into_iter().find_map(|word| {
                let e = lit(cs, j, word)?;
                (boundary(cs, j) && boundary(cs, e)).then_some(e)
            })
        };
        if let Some(e) = after_separator.and_then(|e| lit(cs, spaces(cs, e), second)) {
            return Some(e);
        }
    }
    None
}

/// The optional backtick of `` `? ``, taken when there.
fn opt_tick(cs: &[char], i: usize) -> usize {
    if cs.get(i) == Some(&'`') {
        i + 1
    } else {
        i
    }
}

/// `[\s-]+`: one or more space characters or hyphens; the end of the run.
fn gap(cs: &[char], i: usize) -> Option<usize> {
    let end = run(cs, i, |c| is_space(c) || c == '-');
    (end > i).then_some(end)
}

/// `_BARE_21_SCOPED_RE` at `i` under `re.IGNORECASE`; the end of the match.
fn bare_21_at(cs: &[char], i: usize) -> Option<usize> {
    // only[\s-]+`?"2\.1"`?
    if let Some(j) = lit_ci(cs, i, "only") {
        if let Some(j) = gap(cs, j) {
            if let Some(j) = lit(cs, opt_tick(cs, j), "\"2.1\"") {
                return Some(opt_tick(cs, j));
            }
        }
    }
    // `?"2\.1"`?[\s-]+only
    if let Some(j) = lit(cs, opt_tick(cs, i), "\"2.1\"") {
        if let Some(j) = gap(cs, opt_tick(cs, j)) {
            if let Some(e) = lit_ci(cs, j, "only") {
                return Some(e);
            }
        }
    }
    // scoped entirely to\s+`?"2\.1"`?
    if let Some(j) = lit_ci(cs, i, "scoped entirely to") {
        let k = spaces(cs, j);
        if k > j {
            if let Some(j) = lit(cs, opt_tick(cs, k), "\"2.1\"") {
                return Some(opt_tick(cs, j));
            }
        }
    }
    None
}

/// `_NEGATION_CUE_RE.search(text)` under `re.IGNORECASE`: `\bnot\b|\bnever\b|
/// \bindependent(?:ly|ence)?\b`.
fn negation_cue_in(cs: &[char]) -> bool {
    (0..cs.len()).any(|i| {
        if !boundary(cs, i) {
            return false;
        }
        let whole = |word: &str| lit_ci(cs, i, word).is_some_and(|e| boundary(cs, e));
        whole("not")
            || whole("never")
            || lit_ci(cs, i, "independent").is_some_and(|e| {
                ["ly", "ence", ""]
                    .into_iter()
                    .any(|tail| lit_ci(cs, e, tail).is_some_and(|t| boundary(cs, t)))
            })
    })
}

/// `_PLAN_REVIEW_CONTEXT_RE.search(text)` under `re.IGNORECASE`.
fn plan_review_context_in(cs: &[char]) -> bool {
    let sep = |c: char| is_space(c) || c == '_' || c == '-';
    (0..cs.len()).any(|i| {
        let spaced = |first: &str, second: &str| {
            let j = lit_ci(cs, i, first)?;
            lit_ci(cs, run(cs, j, sep), second)
        };
        let command = |text: &str| lit_ci(cs, i, text).is_some_and(|e| boundary(cs, e));
        spaced("plan", "review").is_some()
            || spaced("plan", "approval").is_some()
            || lit_ci(cs, i, "AWAITING_LOCAL_PLAN").is_some()
            || lit_ci(cs, i, "AWAITING_MANUAL_EXTERNAL_PLAN").is_some()
            || command("/review-plan")
            || command("/apply-plan-review")
            || command("/record-manual-plan-review")
            || lit_ci(cs, i, "TWO_STAGE_PLAN_REVIEW_VERSIONS").is_some()
    })
}

/// `find_governing_version_occurrences(path, text, *, allowlist_whole_document=...)`
/// (line 20105). `allowlist` is any decoded value (`basename in allowlist`).
pub fn find_governing_version_occurrences(
    path: &Value,
    text: &Value,
    allowlist: &Value,
) -> Result<Vec<GoverningVersionFinding>, WorkflowError> {
    let name = basename(path)?;
    if py_in(&Value::String(name.to_owned()), allowlist)? {
        return Ok(Vec::new());
    }
    let text = need_method(text, "splitlines")?;
    let spans: Vec<(i64, i64)> = historical_spans(text)
        .into_iter()
        .map(|(a, b)| (a as i64, b as i64))
        .collect();
    let cs: Vec<char> = text.chars().collect();
    let path = path.as_str().unwrap_or_default();
    let mut findings = Vec::new();
    let forms: [(&'static str, MatchAt); 2] = [
        ("exhaustive_enumeration", enumeration_at),
        ("bare_21_scoped", bare_21_at),
    ];
    for (form, pattern) in forms {
        for (start, end) in finditer(&cs, pattern) {
            let window = &cs[start.saturating_sub(_CONTEXT_WINDOW as usize)
                ..(end + _CONTEXT_WINDOW as usize).min(cs.len())];
            if !plan_review_context_in(window) {
                continue;
            }
            if negation_cue_in(&cs[start.saturating_sub(40)..start]) {
                continue;
            }
            if form == "bare_21_scoped" {
                let w: String = window.iter().collect();
                if w.contains("\"2.2\"") || w.contains("\"1\"") {
                    continue;
                }
            }
            if is_allowlisted_occurrence(start as i64, &spans) {
                continue;
            }
            findings.push(GoverningVersionFinding {
                path: path.to_owned(),
                offset: start,
                line: count_newlines(&cs, start) + 1,
                form,
                snippet: slice(&cs, start.saturating_sub(40), end + 40).replace('\n', " "),
            });
        }
    }
    Ok(findings)
}

/// The default `allowlist_whole_document`.
pub fn default_allowlist() -> Value {
    Value::Array(
        WHOLE_DOCUMENT_ALLOWLIST
            .iter()
            .map(|s| Value::String((*s).to_owned()))
            .collect(),
    )
}

/// `sweep_governing_version_enumeration(paths_and_texts)` (line 20141).
pub fn sweep_governing_version_enumeration(
    paths_and_texts: &Value,
) -> Result<Vec<GoverningVersionFinding>, WorkflowError> {
    let allowlist = default_allowlist();
    let mut findings = Vec::new();
    for (path, text) in py_items(paths_and_texts)? {
        findings.extend(find_governing_version_occurrences(
            &Value::String(path.clone()),
            text,
            &allowlist,
        )?);
    }
    Ok(findings)
}

/// `_strip_markdown_emphasis(text)` (line 20167): the `*` and backtick characters removed.
pub fn strip_markdown_emphasis(text: &Value) -> Result<String, WorkflowError> {
    Ok(need_regex_text(text)?
        .chars()
        .filter(|c| *c != '*' && *c != '`')
        .collect())
}

/// `"1"\s*/\s*"2\.1"\s*only`.
fn cue_versions_only(cs: &[char], i: usize) -> Option<usize> {
    let j = spaces(cs, lit(cs, i, "\"1\"")?);
    let j = spaces(cs, lit(cs, j, "/")?);
    lit(cs, spaces(cs, lit(cs, j, "\"2.1\"")?), "only")
}

/// `no\s+enter_applying_review_feedback\s+call`.
fn cue_no_call(cs: &[char], i: usize) -> Option<usize> {
    let j = lit(cs, i, "no")?;
    let k = spaces(cs, j);
    if k == j {
        return None;
    }
    let j = lit(cs, k, _APPLYING_REVIEW_FEEDBACK_REFERENCE_CUE)?;
    let k = spaces(cs, j);
    if k == j {
        return None;
    }
    lit(cs, k, "call")
}

/// `find_applying_review_feedback_version_claims(path, text)` (line 20239).
pub fn find_applying_review_feedback_version_claims(
    path: &Value,
    text: &Value,
) -> Result<Vec<VersionClaimFinding>, WorkflowError> {
    let stripped = strip_markdown_emphasis(text)?;
    let cs: Vec<char> = stripped.chars().collect();
    let window_size = _APPLYING_REVIEW_FEEDBACK_CONTEXT_WINDOW as usize;
    let cues: [MatchAt; 5] = [
        cue_versions_only,
        |cs, i| lit(cs, i, "never needs this call"),
        |cs, i| lit(cs, i, "for it at all"),
        |cs, i| lit(cs, i, "not called at all"),
        cue_no_call,
    ];
    let mut findings = Vec::new();
    for cue in cues {
        for (start, end) in finditer(&cs, cue) {
            let window = slice(
                &cs,
                start.saturating_sub(window_size),
                (end + window_size).min(cs.len()),
            );
            if !window.contains(_APPLYING_REVIEW_FEEDBACK_REFERENCE_CUE) {
                continue;
            }
            let lowered = py_lower(&window);
            if _APPLYING_REVIEW_FEEDBACK_QUALIFIER_CUES
                .iter()
                .any(|q| lowered.contains(q))
            {
                continue;
            }
            findings.push(VersionClaimFinding {
                path: path.clone(),
                offset: start,
                line: count_newlines(&cs, start) + 1,
                snippet: py_strip(&window).to_owned(),
            });
        }
    }
    Ok(findings)
}

/// `sweep_applying_review_feedback_version_claims(paths_and_texts)` (line 20276).
pub fn sweep_applying_review_feedback_version_claims(
    paths_and_texts: &Value,
) -> Result<Vec<VersionClaimFinding>, WorkflowError> {
    let mut findings = Vec::new();
    for (path, text) in py_items(paths_and_texts)? {
        findings.extend(find_applying_review_feedback_version_claims(
            &Value::String(path.clone()),
            text,
        )?);
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Expected values below were produced by the installed `workflow_state.py` on CPython 3.14.

    #[test]
    fn line_numbers_clamp_like_a_slice() {
        let text = json!("a\nb\nc");
        assert_eq!(line_number_at(&text, &json!(3)).unwrap(), 2);
        assert_eq!(line_number_at(&text, &json!(null)).unwrap(), 3);
        assert_eq!(line_number_at(&text, &json!(-1)).unwrap(), 3);
        assert_eq!(line_number_at(&text, &json!(-100)).unwrap(), 1);
        assert_eq!(line_number_at(&text, &json!(true)).unwrap(), 1);
        assert_eq!(
            line_number_at(&text, &json!("x")).unwrap_err().message(),
            "slice indices must be integers or None or have an __index__ method"
        );
        assert_eq!(
            line_number_at(&json!(["a"]), &json!(1))
                .unwrap_err()
                .message(),
            "list.count() takes exactly one argument (3 given)"
        );
    }

    #[test]
    fn a_governing_version_list_needs_a_plan_review_context() {
        let found = find_governing_version_occurrences(
            &json!("d.md"),
            &json!("plan review \"1\", \"2.1\" only"),
            &default_allowlist(),
        )
        .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].form, "exhaustive_enumeration");
        assert_eq!(found[0].line, 1);
        let none = |t: &str| {
            find_governing_version_occurrences(&json!("d.md"), &json!(t), &default_allowlist())
                .unwrap()
                .is_empty()
        };
        assert!(none("the list \"1\", \"2.1\" appears here"));
        assert!(none("plan review is not \"1\", \"2.1\" scoped"));
        assert!(none("plan review: \"1\" andy \"2.1\""));
        let audit = find_governing_version_occurrences(
            &json!("docs/WORKFLOW_V2_AUDIT.md"),
            &json!(null),
            &default_allowlist(),
        );
        assert!(audit.unwrap().is_empty());
    }

    #[test]
    fn a_historical_unit_exempts_its_heading_and_own_text() {
        let hist = "<!-- review-material-lifecycle: HISTORICAL -->";
        let text = format!("## Old\n{hist}\n\nplan review \"1\", \"2.1\"\n### Child\n\nx\n");
        assert_eq!(historical_spans(&text), vec![(0, 78)]);
        let found =
            find_governing_version_occurrences(&json!("d.md"), &json!(text), &default_allowlist());
        assert!(found.unwrap().is_empty());
    }

    #[test]
    fn version_claims_need_the_reference_and_no_qualifier() {
        let claim = |t: &str| {
            find_applying_review_feedback_version_claims(&json!("d.md"), &json!(t))
                .unwrap()
                .len()
        };
        assert_eq!(claim("`enter_applying_review_feedback` for it at all"), 1);
        assert_eq!(claim("for it at all"), 0);
        assert_eq!(
            claim("enter_applying_review_feedback for it at all (terminal)"),
            0
        );
        assert_eq!(
            claim("makes **no** `enter_applying_review_feedback` call"),
            1
        );
        assert_eq!(
            strip_markdown_emphasis(&json!("*a*`b`_c_")).unwrap(),
            "ab_c_"
        );
    }
}
