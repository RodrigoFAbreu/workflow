//! The parity-harness operations of slice 5i (the marker and narrative parser and the early plan
//! checks of `workflow_state.py`): the `pure_state.<function>` ops of `workflow-core-parity-shim`,
//! dispatched from `pure_state_ops3`. Arguments and frames follow the earlier slices.
//!
//! A `text` argument is any decoded value: a function whose first act on it is a `str` method
//! (`splitlines`, `count`, `lstrip`) answers `AttributeError` for another type, one that hands it
//! to a compiled pattern answers `TypeError` (`markers::need_method`, `markers::need_regex_text`).
//! A `MarkdownUnit` cannot travel as JSON: the unit functions take the document text and a
//! `which` (`"doc"` for `document_level_unit`, or the index into `parse_markdown_units`), as the
//! Python wrappers (`ps7_*`) do, and a unit answers `{level, heading, own_text, full_text,
//! start_line, children}` with its children nested.

use std::path::Path;
use std::rc::Rc;

use serde_json::{json, Map, Value};

use crate::fingerprint_ops::Frame;
use crate::git::SystemGit;
use crate::pure_state::marker_sweeps as sweeps;
use crate::pure_state::markers::{self as m, need_method, need_regex_text, MarkdownUnit};
use crate::pure_state::plan_checks as plan;
use crate::pure_state_ops::{json_frame, outcome, str_frame, BadArgs, Call};
use crate::pure_state_ops4::{error_outcome, flag, opt_str_frame, optional, root_of};

fn unit_value(unit: &MarkdownUnit) -> Value {
    json!({
        "level": unit.level,
        "heading": unit.heading,
        "own_text": unit.own_text,
        "full_text": unit.full_text,
        "start_line": unit.start_line,
        "children": unit.children.iter().map(|c| unit_value(c)).collect::<Vec<_>>(),
    })
}

fn strings(list: Vec<String>) -> Value {
    Value::Array(list.into_iter().map(Value::String).collect())
}

/// The unit a case names: `"doc"` or an index into the document's units.
fn unit_of(text: &str, which: &Value) -> Result<Rc<MarkdownUnit>, BadArgs> {
    match which {
        Value::String(s) if s == "doc" => Ok(Rc::new(m::document_level_unit(text))),
        Value::Number(n) => {
            let index = n.as_u64().ok_or("which must be a non-negative integer")? as usize;
            m::parse_markdown_units(text)
                .get(index)
                .cloned()
                .ok_or_else(|| "which names no unit".to_owned())
        }
        _ => Err("which must be \"doc\" or an index".to_owned()),
    }
}

fn governing_value(f: &sweeps::GoverningVersionFinding) -> Value {
    json!({"path": f.path, "offset": f.offset, "line": f.line, "form": f.form, "snippet": f.snippet})
}

fn claim_value(f: &sweeps::VersionClaimFinding) -> Value {
    json!({"path": f.path, "offset": f.offset, "line": f.line, "snippet": f.snippet})
}

fn int_arg(v: &Value) -> Result<i64, BadArgs> {
    v.as_i64().ok_or_else(|| "expected an integer".to_owned())
}

fn spans_arg(v: &Value) -> Result<Vec<(i64, i64)>, BadArgs> {
    let Value::Array(items) = v else {
        return Err("historical_spans must be a list".to_owned());
    };
    items
        .iter()
        .map(|pair| match pair.as_array().map(Vec::as_slice) {
            Some([a, b]) => Ok((int_arg(a)?, int_arg(b)?)),
            _ => Err("a span must be a pair".to_owned()),
        })
        .collect()
}

fn path_of(c: &Call, index: usize, name: &str) -> Result<Option<String>, BadArgs> {
    optional(c, Some(index), name)
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("argument {name} must be a string or null"))
        })
        .transpose()
}

/// The arguments the three assertions and the work-item gate share.
struct PlanArgs<'a> {
    root: &'a Path,
    work_item_id: &'a str,
    state: Option<&'a Value>,
    pin_dir: Option<String>,
    allow: bool,
}

fn plan_args<'a>(c: &Call<'a>) -> Result<PlanArgs<'a>, BadArgs> {
    Ok(PlanArgs {
        root: root_of(c.string(Some(0), "repo_root")?),
        work_item_id: c.string(Some(1), "work_item_id")?,
        state: optional(c, None, "state"),
        pin_dir: path_of(c, 99, "pin_dir")?,
        allow: flag(c, None, "allow_bound_regeneration", false)?,
    })
}

/// Run the op `pure_state.<name>`; `Ok(None)` when `name` is not one of this slice's ops.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    let frame = match name {
        "render_marker" => outcome(m::render_marker(c.value(a0, "state")?), str_frame),
        "parse_marker" => outcome(
            need_regex_text(c.value(a0, "text")?).map(m::parse_marker),
            |r| r.map_or_else(|| json_frame(&Value::Null), str_frame),
        ),
        "parse_markdown_units" => outcome(
            need_method(c.value(a0, "text")?, "splitlines").map(m::parse_markdown_units),
            |units| json_frame(&Value::Array(units.iter().map(|u| unit_value(u)).collect())),
        ),
        "document_level_unit" => outcome(
            need_method(c.value(a0, "text")?, "splitlines").map(m::document_level_unit),
            |u| json_frame(&unit_value(&u)),
        ),
        "_first_nonblank_line" => outcome(
            need_method(c.value(a0, "text")?, "splitlines").map(m::first_nonblank_line),
            str_frame,
        ),
        "unit_state" => {
            let text = c.string(a0, "text")?;
            let unit = unit_of(text, c.value(a1, "which")?)?;
            let (state, explicit) = m::unit_state(&unit);
            json_frame(&json!([state, explicit]))
        }
        "find_named_top_level_units" | "key_order_of_find_named_top_level_units" => {
            let text = c.value(a0, "text")?;
            let names = c.value(a1, "names")?;
            let result = need_method(text, "splitlines")
                .map(m::parse_markdown_units)
                .and_then(|units| m::find_named_top_level_units(&units, names));
            outcome(result, |found| {
                if name.starts_with("key_order") {
                    json_frame(&strings(found.into_iter().map(|(k, _)| k).collect()))
                } else {
                    let mut map = Map::new();
                    for (k, unit) in found {
                        map.insert(k, unit.map_or(Value::Null, |u| unit_value(&u)));
                    }
                    json_frame(&Value::Object(map))
                }
            })
        }
        "check_marker_presence_whole_document" => outcome(
            need_method(c.value(a0, "text")?, "splitlines")
                .map(m::check_marker_presence_whole_document),
            |b| json_frame(&Value::Bool(b)),
        ),
        "check_marker_presence_plan_sections" => {
            let names = c.value(a1, "section_names")?;
            outcome(
                need_method(c.value(a0, "text")?, "splitlines")
                    .and_then(|t| m::check_marker_presence_plan_sections(t, names)),
                |v| json_frame(&strings(v)),
            )
        }
        "find_forbidden_narrative" => outcome(
            need_regex_text(c.value(a0, "text")?).map(m::find_forbidden_narrative),
            |v| json_frame(&strings(v)),
        ),
        "check_narrative_content" => {
            let text = c.string(a0, "text")?;
            let unit = unit_of(text, c.value(a1, "which")?)?;
            json_frame(&strings(m::check_narrative_content(&unit)))
        }
        "mark_missing_units_current" => {
            let names = c.value(a1, "section_names")?;
            outcome(
                need_method(c.value(a0, "text")?, "splitlines")
                    .and_then(|t| m::mark_missing_units_current(t, names)),
                str_frame,
            )
        }
        "_line_number_at" => outcome(
            sweeps::line_number_at(c.value(a0, "text")?, c.value(a1, "offset")?),
            |n| json_frame(&json!(n)),
        ),
        "_is_allowlisted_occurrence" => {
            let (offset, spans) = (
                int_arg(c.value(a1, "offset")?)?,
                spans_arg(c.value(a2, "historical_spans")?)?,
            );
            json_frame(&Value::Bool(sweeps::is_allowlisted_occurrence(
                offset, &spans,
            )))
        }
        "_historical_spans" => outcome(
            need_method(c.value(a0, "text")?, "splitlines").map(sweeps::historical_spans),
            |spans| json_frame(&json!(spans)),
        ),
        "find_governing_version_occurrences" => {
            let default = sweeps::default_allowlist();
            let allowlist = c.get(None, "allowlist_whole_document").unwrap_or(&default);
            outcome(
                sweeps::find_governing_version_occurrences(
                    c.value(a0, "path")?,
                    c.value(a1, "text")?,
                    allowlist,
                ),
                |v| json_frame(&Value::Array(v.iter().map(governing_value).collect())),
            )
        }
        "sweep_governing_version_enumeration" => outcome(
            sweeps::sweep_governing_version_enumeration(c.value(a0, "paths_and_texts")?),
            |v| json_frame(&Value::Array(v.iter().map(governing_value).collect())),
        ),
        "_strip_markdown_emphasis" => outcome(
            sweeps::strip_markdown_emphasis(c.value(a0, "text")?),
            str_frame,
        ),
        "find_applying_review_feedback_version_claims" => outcome(
            sweeps::find_applying_review_feedback_version_claims(
                c.value(a0, "path")?,
                c.value(a1, "text")?,
            ),
            |v| json_frame(&Value::Array(v.iter().map(claim_value).collect())),
        ),
        "sweep_applying_review_feedback_version_claims" => outcome(
            sweeps::sweep_applying_review_feedback_version_claims(c.value(a0, "paths_and_texts")?),
            |v| json_frame(&Value::Array(v.iter().map(claim_value).collect())),
        ),
        "_files_paragraph_path" => outcome(
            need_method(c.value(a0, "span")?, "strip").map(plan::files_paragraph_path),
            opt_str_frame,
        ),
        "plan_named_paths" | "key_order_of_plan_named_paths" => outcome(
            need_regex_text(c.value(a0, "plan_text")?).and_then(plan::plan_named_paths),
            |named| {
                if name.starts_with("key_order") {
                    json_frame(&strings(named.into_iter().map(|(k, _)| k).collect()))
                } else {
                    let mut map = Map::new();
                    for (k, paths) in named {
                        map.insert(k, strings(paths));
                    }
                    json_frame(&Value::Object(map))
                }
            },
        ),
        "plan_files_advisory" => {
            let registry = c.value(a1, "registry")?;
            outcome(
                need_regex_text(c.value(a0, "plan_text")?)
                    .and_then(|t| plan::plan_files_advisory(t, registry)),
                opt_str_frame,
            )
        }
        "plan_size_advisory" => outcome(
            plan::plan_size_advisory(c.value(a0, "registry")?),
            opt_str_frame,
        ),
        "_plan_early_check_work_item" => {
            let p = plan_args(c)?;
            error_outcome(
                plan::plan_early_check_work_item(p.root, p.work_item_id, p.state, p.allow),
                |v| json_frame(&v.unwrap_or(Value::Null)),
            )
        }
        "assert_plan_checkpoint_anchors"
        | "assert_plan_governing_version_sweep"
        | "assert_plan_artifact_declaration_coverage" => {
            let p = plan_args(c)?;
            let git = SystemGit::default();
            let pin = p.pin_dir.as_deref().map(Path::new);
            let result = match name {
                "assert_plan_checkpoint_anchors" => plan::assert_plan_checkpoint_anchors(
                    &git,
                    p.root,
                    p.work_item_id,
                    p.state,
                    pin,
                    p.allow,
                ),
                "assert_plan_governing_version_sweep" => plan::assert_plan_governing_version_sweep(
                    &git,
                    p.root,
                    p.work_item_id,
                    p.state,
                    pin,
                    p.allow,
                ),
                _ => plan::assert_plan_artifact_declaration_coverage(
                    &git,
                    p.root,
                    p.work_item_id,
                    p.state,
                    pin,
                    p.allow,
                ),
            };
            error_outcome(result, |()| json_frame(&Value::Null))
        }
        _ => return crate::pure_state_ops9::call(name, c),
    };
    Ok(Some(frame))
}
