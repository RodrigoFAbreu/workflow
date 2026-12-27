//! The checklist: its section, and the choice of the shape that decides its flows. What a shape
//! would drop is refused, with the lines that no flow holds.

use std::collections::BTreeSet;

use workflow_core::pyfmt::posixpath::normpath;
use workflow_core::pyfmt::{is_space, py_lower, py_repr_str, py_strip};

use super::matchers;
use super::shapes::{self, cut, holds, Found, Lines, Row, Span};
use super::{string, Refusal, RefusalKind, Result};
use crate::runtime::evidence;
use crate::value::Value;

pub const SECTION_TITLE: &str = "Functional review checklist";
/// How a refusal names a table row without a first cell, and how many names it shows.
pub const EMPTY_NAME: &str = "(empty)";
pub const EVIDENCE_NAMES: usize = 8;
/// How many items the evidence of a refusal lists.
const EVIDENCE_ITEMS: usize = 20;
pub const FLOW_SHAPES: [&str; 4] = [
    "table rows whose first cell is a flow label (`| A | do | expect |`, `| F1 | ... |`)",
    "bold labelled paragraphs (`**A. The title.**`, `**Optional, K. Title.**`, `**Flow K: Title.**`)",
    "headings below the section's own that start with a label or `Flow`",
    "a top-level numbered list",
];
/// What a flow label is, for the refusals.
pub const LABEL_RULE: &str =
    "A flow label is a letter with up to two digits (`A`, `F1`), or a number of one or two digits with dotted \
     parts and one optional letter (`7`, `3a`, `6.1`), either with one hyphenated qualifier (`6b-split`)";
/// The name of a bold `Flow` line that no shape reads.
pub const UNREAD_FLOW_SHAPE: &str = "bold Flow line";
pub const UNREAD_FLOW_FIX: &str =
    "Write each as `**Flow K: Title.**` (or a heading `### Flow K: Title`), or put the line inside \
     the flow it belongs to";
const INTERIOR_NAME_CHARS: usize = 60;
pub const NEAR_MISS_HEADINGS: usize = 5;

/// One flow: the Controller's id (`flow-N`), the checklist's own label, and the text of its row,
/// paragraph, heading block or item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Flow {
    pub flow_id: String,
    pub label: String,
    pub text: String,
}

/// The checklist section: the level of its heading (0 for a linked file), its lines, and the line of
/// the file that the first of them is on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Section {
    pub level: usize,
    pub lines: Vec<String>,
    pub first_line: usize,
}

/// Reads the file that a checklist links to. The path is relative to the checklist's own folder, and
/// may start with `..`: the reader decides whether it is inside the repository. `None` is a file
/// that is outside it or does not exist.
pub type ReadFile<'a> = &'a dyn Fn(&str) -> Result<Option<String>>;

fn split(text: &str) -> Vec<String> {
    text.split('\n').map(str::to_owned).collect()
}

/// The section under the heading [`SECTION_TITLE`], up to the next heading of the same or a higher
/// level.
pub fn checklist_section(text: &str) -> Option<Section> {
    let text = split(text);
    let lines = Lines::new(&text);
    let wanted = py_lower(SECTION_TITLE);
    let (start, level) = (0..lines.len()).find_map(|index| {
        let (level, title) = lines.heading(index)?;
        (py_lower(py_strip(title)) == wanted).then_some((index, level))
    })?;
    let end = lines.block_end(start, level);
    Some(Section {
        level,
        lines: text[start + 1..end].to_vec(),
        first_line: start + 2,
    })
}

// ---------------------------------------------------------------------------------- the refusals

fn count(value: usize) -> Value {
    Value::Int(value.to_string())
}

/// The first items of a refusal's evidence.
fn listed<T>(items: &[T], shown: impl Fn(&T) -> Value) -> Value {
    Value::List(items.iter().take(EVIDENCE_ITEMS).map(shown).collect())
}

fn dict(items: Vec<(&str, Value)>) -> Value {
    Value::Dict(evidence(items))
}

/// The first names, and how many more there are.
fn named(names: impl ExactSizeIterator<Item = String>) -> String {
    let more = names.len().saturating_sub(EVIDENCE_NAMES);
    let shown: Vec<String> = names.take(EVIDENCE_NAMES).collect();
    let shown = shown.join(", ");
    if more > 0 {
        format!("{shown}, and {more} more")
    } else {
        shown
    }
}

fn unrecognised(reason: &str, facts: Vec<(&str, Value)>) -> Refusal {
    let shapes: Vec<String> = (1..)
        .zip(FLOW_SHAPES)
        .map(|(number, shape)| format!("({number}) {shape}"))
        .collect();
    let some = facts
        .iter()
        .any(|(key, value)| *key == "recognised" && *value != Value::int(0));
    let lead = if some {
        format!("the flows of the '{SECTION_TITLE}' section are only partly recognised")
    } else {
        format!("no functional flow can be recognised in the '{SECTION_TITLE}' section")
    };
    let mut items = vec![
        ("section", string(SECTION_TITLE)),
        ("reason", string(reason)),
    ];
    items.extend(facts);
    Refusal {
        kind: RefusalKind::ChecklistUnrecognised,
        message: format!(
            "{lead}: {reason}. The section has to carry flows of one of these shapes: {}. Fix the \
             checklist, or set `functional.automated` false to keep the person's stop.",
            shapes.join("; ")
        ),
        evidence: evidence(items),
    }
}

/// A shape recognised some of its items and not all.
fn partly_recognised(shape: &str, recognised: usize, mut bad: Vec<(usize, String)>) -> Refusal {
    bad.sort();
    let total = recognised + bad.len();
    let shown = named(bad.iter().map(|(_, name)| format!("`{name}`")));
    unrecognised(
        &format!(
            "the {shape} shape recognised {recognised} of {total} items; not recognised: {shown}. {LABEL_RULE}"
        ),
        vec![
            ("shape", string(shape)),
            ("recognised", count(recognised)),
            ("total", count(total)),
            ("unrecognised", listed(&bad, |(_, name)| string(name))),
        ],
    )
}

/// An item that another shape recognised and that would not run.
#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Dropped {
    line: usize,
    shape: &'static str,
    label: String,
}

fn dropped_refusal(deciding: &str, read: usize, dropped: &[Dropped]) -> Refusal {
    let shown = named(
        dropped
            .iter()
            .map(|d| format!("`{}` ({})", d.label, d.shape)),
    );
    let number = dropped.len();
    unrecognised(
        &format!(
            "the {deciding} shape decided {read} flow(s); {number} item(s) another shape recognised neither \
             start inside one of them nor hold a row of a table that decided, and would not run: {shown}. Put \
             each inside a flow of the {deciding} shape, or give the section one shape"
        ),
        vec![
            ("shape", string(deciding)),
            ("recognised", count(read)),
            ("total", count(read + number)),
            ("unrecognised", listed(dropped, |d| string(&d.label))),
            (
                "dropped",
                listed(dropped, |d| {
                    dict(vec![("shape", string(d.shape)), ("label", string(&d.label))])
                }),
            ),
        ],
    )
}

fn unread_text(items: &[(usize, String)]) -> String {
    named(
        items
            .iter()
            .map(|(line, name)| format!("line {line} `{name}`")),
    )
}

fn unread_evidence(items: &[(usize, String)]) -> Value {
    listed(items, |(line, name)| {
        dict(vec![("line", count(*line)), ("text", string(name))])
    })
}

fn unread_refusal(deciding: &str, read: usize, items: &[(usize, String)]) -> Refusal {
    let number = items.len();
    unrecognised(
        &format!(
            "{number} line(s) begin `**Flow` and no shape reads them as a flow header; none starts inside a \
             flow or holds a row of a table that decided, so the tester would never run them: {}. \
             {UNREAD_FLOW_FIX}",
            unread_text(items)
        ),
        vec![
            ("shape", string(deciding)),
            ("recognised", count(read)),
            ("total", count(read + number)),
            ("unread", unread_evidence(items)),
        ],
    )
}

/// A line between two flows that no flow holds.
struct Interior<'a> {
    line: usize,
    before: &'a str,
    after: &'a str,
}

fn interior_refusal(found: &Found, first: &str, left: &[Interior], first_line: usize) -> Refusal {
    let (flows, number) = (found.items.len(), left.len());
    let Interior {
        line,
        before,
        after,
    } = &left[0];
    unrecognised(
        &format!(
            "the bold shape read {flows} flow(s), and {number} line(s) between two of them belong to no flow, \
             so the tester would never see them: the first is line {} {}, after flow `{before}` and before flow \
             `{after}`. Put the text inside the flow it belongs to, or move the section to the end of the \
             checklist",
            line + first_line,
            py_repr_str(cut(py_strip(first), INTERIOR_NAME_CHARS)),
        ),
        vec![
            ("shape", string("bold")),
            ("recognised", count(flows)),
            ("total", count(flows)),
            (
                "interior",
                listed(left, |i| {
                    dict(vec![
                        ("line", count(i.line + first_line)),
                        ("before", string(i.before)),
                        ("after", string(i.after)),
                    ])
                }),
            ),
        ],
    )
}

/// The document has no checklist section: the refusal lists the headings that look like it.
fn missing_section(text: &str) -> Refusal {
    let text = split(text);
    let lines = Lines::new(&text);
    let near: Vec<(usize, &str)> = (0..lines.len())
        .filter_map(|index| {
            let (_, title) = lines.heading(index)?;
            let words = py_lower(title);
            let close = words.contains("checklist")
                && (words.contains("functional") || words.contains("review"));
            close.then(|| (index + 1, py_strip(title)))
        })
        .take(NEAR_MISS_HEADINGS)
        .collect();
    let mut reason = format!(
        "the section is missing: write a heading named exactly '{SECTION_TITLE}' (any heading level, any case)"
    );
    if !near.is_empty() {
        let shown: Vec<String> = near
            .iter()
            .map(|(line, name)| format!("line {line} {}", py_repr_str(name)))
            .collect();
        reason += &format!("; headings that are not that heading: {}", shown.join(", "));
    }
    let headings = listed(&near, |(line, name)| {
        dict(vec![("line", count(*line)), ("heading", string(*name))])
    });
    unrecognised(&reason, vec![("near_headings", headings)])
}

// ----------------------------------------------------------------------------- the deciding shape

/// The flows of the tables that hold a recognised row. Every row of such a table that is not empty
/// must have a label.
fn table_flows(rows: &[Row]) -> Result<Vec<(String, String)>> {
    let proven: BTreeSet<usize> = recognised(rows).map(|row| row.table).collect();
    let flows: Vec<_> = recognised(rows)
        .map(|row| (row.label.clone(), row.text.clone()))
        .collect();
    let bad: Vec<(usize, String)> = rows
        .iter()
        .filter(|row| proven.contains(&row.table) && !row.recognised() && !row.blank)
        .map(|row| (row.line, first_cell(row).to_owned()))
        .collect();
    if bad.is_empty() {
        Ok(flows)
    } else {
        Err(partly_recognised("table", flows.len(), bad).into())
    }
}

fn recognised(rows: &[Row]) -> impl Iterator<Item = &Row> {
    rows.iter().filter(|row| row.recognised())
}

fn first_cell(row: &Row) -> &str {
    if row.label.is_empty() {
        EMPTY_NAME
    } else {
        &row.label
    }
}

/// What the shapes found besides the one that decides.
struct Accounts<'a> {
    found_by: [(&'static str, &'a Found); 4],
    regions: Vec<Span>,
    first_line: usize,
}

impl Accounts<'_> {
    /// Refuses the items of the other shapes that would not run: those that do not start inside a
    /// flow that was read, hold no row of a table that decided, and are in no region without flows.
    fn settle(
        &self,
        deciding: &str,
        read: usize,
        spans: &[Span],
        held_rows: &[usize],
    ) -> Result<()> {
        let mut dropped = Vec::new();
        for (shape, found) in self.found_by.iter().filter(|(shape, _)| *shape != deciding) {
            for item in &found.items {
                let line = item.span.0;
                let inside = |spans: &[Span]| spans.iter().any(|span| holds(*span, line));
                if !inside(spans)
                    && !held_rows.iter().any(|row| holds(item.span, *row))
                    && !inside(&self.regions)
                {
                    let label = item.label.clone();
                    dropped.push(Dropped { line, shape, label });
                }
            }
        }
        if dropped.is_empty() {
            return Ok(());
        }
        dropped.sort();
        let unread: Vec<(usize, String)> = dropped
            .iter()
            .filter(|item| item.shape == UNREAD_FLOW_SHAPE)
            .map(|item| (item.line + self.first_line, item.label.clone()))
            .collect();
        Err(if unread.is_empty() {
            dropped_refusal(deciding, read, &dropped)
        } else {
            unread_refusal(deciding, read, &unread)
        }
        .into())
    }

    fn settle_table(&self, rows: &[Row], read: usize) -> Result<()> {
        let held: Vec<usize> = recognised(rows).map(|row| row.line).collect();
        let spans: Vec<Span> = held.iter().map(|line| (*line, line + 1)).collect();
        self.settle("table", read, &spans, &held)
    }
}

/// The lines between two bold flows that no flow holds, but for blank ones, headings and a lone
/// `**Flows...**`.
fn interior<'a>(found: &'a Found, lines: &Lines) -> Vec<Interior<'a>> {
    let mut left = Vec::new();
    for pair in found.items.windows(2) {
        for line in pair[0].span.1..pair[1].span.0 {
            let introducer = lines.open(line).is_some_and(matchers::is_flows_introducer);
            let blank = lines.get(line).chars().all(is_space);
            if !blank && lines.heading(line).is_none() && !introducer {
                left.push(Interior {
                    line,
                    before: &pair[0].label,
                    after: &pair[1].label,
                });
            }
        }
    }
    left
}

/// The (label, text) of each flow. A table decides when one of its rows has a label of the old form,
/// or when no other shape finds a flow; otherwise the first of the bold, heading and numbered shapes
/// that finds one.
fn flows_of(section: &Section) -> Result<Vec<(String, String)>> {
    let lines = Lines::new(&section.lines);
    let rows = shapes::table_rows(&lines);
    let bold = shapes::paragraphs(&lines);
    let headings = shapes::headings(&lines, section.level);
    let numbered = shapes::numbered(&lines);
    let unread = shapes::unread_flow_lines(&lines);
    let accounts = Accounts {
        found_by: [
            ("bold", &bold),
            ("heading", &headings),
            ("numbered", &numbered),
            (UNREAD_FLOW_SHAPE, &unread),
        ],
        regions: shapes::nonflow_regions(&lines, section.level),
        first_line: section.first_line,
    };
    if !recognised(&rows).any(|row| matchers::is_old_label(&row.label)) {
        for (shape, found) in &accounts.found_by[..3] {
            if found.items.is_empty() {
                continue;
            }
            let spans = found.spans();
            let loose = recognised(&rows)
                .filter(|row| !spans.iter().any(|span| holds(*span, row.line)))
                .map(|row| (row.line, row.label.clone()));
            let bad: Vec<_> = found.unrecognised.iter().cloned().chain(loose).collect();
            let read = found.items.len();
            if !bad.is_empty() {
                return Err(partly_recognised(shape, read, bad).into());
            }
            accounts.settle(shape, read, &spans, &[])?;
            if *shape == "bold" {
                let left = interior(found, &lines);
                if let Some(first) = left.first() {
                    let first = lines.get(first.line);
                    return Err(interior_refusal(found, first, &left, section.first_line).into());
                }
            }
            let items = found.items.iter();
            return Ok(items.map(|i| (i.label.clone(), i.text.clone())).collect());
        }
    }
    let flows = table_flows(&rows)?;
    if !flows.is_empty() {
        accounts.settle_table(&rows, flows.len())?;
    }
    Ok(flows)
}

/// The refusal of a section in which no shape finds a flow.
fn no_flow(section: &Section) -> Refusal {
    let lines = Lines::new(&section.lines);
    let regions = shapes::nonflow_regions(&lines, section.level);
    let unread: Vec<(usize, String)> = shapes::unread_flow_lines(&lines)
        .items
        .into_iter()
        .filter(|item| !regions.iter().any(|region| holds(*region, item.span.0)))
        .map(|item| (item.span.0 + section.first_line, item.label))
        .collect();
    let rows = shapes::table_rows(&lines);
    let cells: Vec<&str> = rows
        .iter()
        .filter(|row| !row.blank)
        .map(first_cell)
        .take(EVIDENCE_NAMES)
        .collect();
    let mut reason = "none of the four shapes finds a flow".to_owned();
    let mut facts = Vec::new();
    if !cells.is_empty() {
        let shown: Vec<String> = cells.iter().map(|cell| format!("`{cell}`")).collect();
        reason += &format!(
            "; no table row has a flow label as its first cell (first cells: {}). {LABEL_RULE}",
            shown.join(", ")
        );
        facts.push(("first_cells", listed(&cells, |cell| string(*cell))));
    }
    if !unread.is_empty() {
        reason += &format!(
            "; {} line(s) begin `**Flow` and no shape reads them: {}. {UNREAD_FLOW_FIX}",
            unread.len(),
            unread_text(&unread)
        );
        facts.push(("unread", unread_evidence(&unread)));
    }
    unrecognised(&reason, facts)
}

// --------------------------------------------------------------------------------------- the reader

/// The path that a section names when it is only one link, and that can be a path of a repository.
fn linked_path(lines: &[String]) -> Option<String> {
    let mut content = lines
        .iter()
        .map(|line| py_strip(line))
        .filter(|line| !line.is_empty());
    let (Some(only), None) = (content.next(), content.next()) else {
        return None;
    };
    let target = matchers::link_target(only)?;
    let target = target.split('#').next().unwrap_or_default();
    let elsewhere = ["/", "~", "mailto:"];
    if target.is_empty()
        || target.contains("://")
        || elsewhere.iter().any(|start| target.starts_with(start))
        || target.contains('\0')
    {
        return None;
    }
    let normal = String::from_utf8(normpath(target.as_bytes())).ok()?;
    (!matches!(normal.as_str(), "." | "..") && !normal.contains('\\')).then_some(normal)
}

/// The checklist's section, or the file that it links to.
pub(super) fn section_of(text: &str, read_file: Option<ReadFile>) -> Result<Section> {
    let section = checklist_section(text).ok_or_else(|| missing_section(text))?;
    let Some(link) = linked_path(&section.lines) else {
        return Ok(section);
    };
    let content = match read_file {
        Some(read) => read(&link)?,
        None => None,
    };
    let content = content.ok_or_else(|| {
        let reason = format!(
            "the linked file {} cannot be read: a link resolves from the checklist's own folder and must name a \
             tracked file inside the repository",
            py_repr_str(&link)
        );
        unrecognised(&reason, vec![("link", string(&link))])
    })?;
    Ok(Section {
        level: 0,
        lines: split(&content),
        first_line: 1,
    })
}

/// The flows of the checklist in `text`, numbered in its own order. A section that is only a link is
/// read from that file.
pub fn read_flows(text: &str, read_file: Option<ReadFile>) -> Result<Vec<Flow>> {
    let section = section_of(text, read_file)?;
    let flows = flows_of(&section)?;
    if flows.is_empty() {
        return Err(no_flow(&section).into());
    }
    let numbered = (1..).zip(flows);
    let flow = |(number, (label, text)): (usize, _)| Flow {
        flow_id: format!("{}{number}", super::FLOW_ID_PREFIX),
        label,
        text,
    };
    Ok(numbered.map(flow).collect())
}
