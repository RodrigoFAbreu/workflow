//! The parity shim's ops of slice FG2 (`fg2.<function>`): one op per ported function of
//! [`crate::fingerprint_changes`], taking the JSON arguments of the Python wrappers in
//! `rust/parity/adapters/wrappers/fg2.py` (`fg2_*`) and answering the frame they would print.
//! Warnings go to stderr, as Python prints them.

use std::path::Path;

use serde_json::{Map, Value};

use crate::errors::WorkflowError;
use crate::fingerprint::ChangesSection;
use crate::fingerprint_changes as fc;
use crate::fingerprint_git::ImplementationClassification;
use crate::git::SystemGit;
use crate::parity_ops::{bad, frame, Args, BadRequest, Frame};
use crate::pyfmt::ops::PyDict;
use crate::pyfmt::setorder::frozenset_of;
use crate::wferr::Error;

fn exception(e: impl Into<Error>) -> Frame {
    let e = e.into();
    Frame::Exception(format!("{}: {}", e.class_name(), e.message()))
}

macro_rules! tri {
    ($r:expr) => {
        match $r {
            Ok(v) => v,
            Err(e) => return Ok(Some(exception(e))),
        }
    };
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|b| char::from(*b)).collect()
}

fn latin1_bytes(text: &str, what: &str) -> Result<Vec<u8>, BadRequest> {
    text.chars()
        .map(|c| {
            u8::try_from(u32::from(c))
                .map_err(|_| BadRequest(format!("{what} holds {c:?}, not a byte")))
        })
        .collect()
}

/// `None` or the bytes as a `#bytes` frame.
fn opt_bytes(r: Result<Option<Vec<u8>>, Error>) -> Frame {
    frame(r, |b| b.map_or(Frame::Json(Value::Null), Frame::Bytes))
}

/// The four mappings of a classification, `MappingProxyType(dict(x))` each, in order.
fn sets_arg(
    a: &Args<'_>,
    i: usize,
    name: &str,
) -> Result<Result<ImplementationClassification, WorkflowError>, BadRequest> {
    let Value::Array(items) = a.raw(i, name)? else {
        return bad(format!("{}: {name} must be a list of four mappings", a.op));
    };
    if items.len() != 4 {
        return bad(format!("{}: {name} must be a list of four mappings", a.op));
    }
    Ok((|| {
        Ok(ImplementationClassification {
            protected_paths: PyDict::of(&items[0])?,
            protected_prefixes: PyDict::of(&items[1])?,
            excluded_paths: PyDict::of(&items[2])?,
            excluded_prefixes: PyDict::of(&items[3])?,
        })
    })())
}

fn baseline_value(b: Option<fc::StageBaseline>) -> Value {
    match b {
        None => Value::Null,
        Some(b) => {
            let mut m = b.record;
            m.insert("verdict_text".into(), Value::String(b.verdict_text));
            m.insert(
                "pin_dir".into(),
                b.pin_dir.map_or(Value::Null, |p| {
                    Value::String(crate::pyfmt::os::path_text(&p))
                }),
            );
            Value::Object(m)
        }
    }
}

fn opt_path<'a>(a: &Args<'a>, i: usize, name: &str) -> Result<Option<&'a Path>, BadRequest> {
    match a.opt(i, name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(Path::new(s.as_str()))),
        Some(_) => bad(format!("{}: {name} must be a string or null", a.op)),
    }
}

/// A section builder of `_collect_sections` from its JSON spec (see the wrapper).
fn builder(spec: Option<&Value>, role: &str) -> Result<Result<fc::Built, Error>, BadRequest> {
    let Some(spec) = spec else {
        // `builders[role]` of a dict without the role
        return Ok(Err(Error::builtin(
            "KeyError",
            crate::pyfmt::py_repr_str(role),
        )));
    };
    if let Some(basis) = spec.get("basis") {
        let diff = basis.get("diff").and_then(Value::as_str).unwrap_or("");
        return Ok(Ok(fc::Built::Basis(ChangesSection::Basis {
            previous_id: None,
            previous_revision: None,
            extra_lines: Vec::new(),
            findings: String::new(),
            diff: latin1_bytes(diff, "diff")?,
        })));
    }
    if let Some(reason) = spec.get("no_basis").and_then(Value::as_str) {
        let reason: &'static str = match reason {
            fc::SECTION_NO_RECORD => fc::SECTION_NO_RECORD,
            fc::SECTION_UNIDENTIFIABLE => fc::SECTION_UNIDENTIFIABLE,
            _ => return bad("collect_sections: no_basis must name one of the two reasons"),
        };
        return Ok(Ok(fc::Built::NoBasis(reason)));
    }
    match spec
        .get("raise")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    {
        Some([Value::String(class), Value::String(message)]) => {
            let class: &'static str = match class.as_str() {
                "ValueError" => "ValueError",
                "KeyError" => "KeyError",
                "RuntimeError" => "RuntimeError",
                "TypeError" => "TypeError",
                _ => return bad("collect_sections: unsupported exception class"),
            };
            // `str(KeyError(m))` is `repr(m)`
            let text = if class == "KeyError" {
                crate::pyfmt::py_repr_str(message)
            } else {
                message.clone()
            };
            Ok(Err(Error::builtin(class, text)))
        }
        _ => bad("collect_sections: a spec is basis, no_basis or raise"),
    }
}

/// The `setup` keyword (see the wrapper): `{"git": [args]}` and `{"mkdir": path}` steps, in order.
fn run_setup(a: &Args<'_>) -> Result<(), BadRequest> {
    let steps = match a.kwargs.get("setup") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Array(steps)) => steps,
        Some(_) => return bad(format!("{}: setup must be a list", a.op)),
    };
    for step in steps {
        if let Some(args) = step.get("git").and_then(Value::as_array) {
            let Some(args) = args
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<&str>>>()
            else {
                return bad("setup: git arguments must be strings");
            };
            let out = std::process::Command::new("git")
                .args(&args)
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| BadRequest(format!("setup: git {args:?}: {e}")))?;
            if !out.status.success() {
                return bad(format!("setup: git {args:?} failed"));
            }
        } else if let Some(path) = step.get("mkdir").and_then(Value::as_str) {
            std::fs::create_dir_all(path).map_err(|e| BadRequest(format!("setup: {e}")))?;
        } else {
            return bad(format!("{}: unknown setup step", a.op));
        }
    }
    Ok(())
}

/// Runs one op of slice FG2. `Ok(None)` is not one of its ops.
pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let a = Args { op, args, kwargs };
    let Some(name) = op.strip_prefix("fg2.") else {
        return Ok(None);
    };
    run_setup(&a)?;
    let git = SystemGit::default();
    let p = |i: usize, n: &str| a.string(i, n).map(Path::new);
    let f = match name {
        "_snapshot_pin" => frame(
            crate::fingerprint_from_pin::snapshot_pin(
                &git,
                p(0, "repo_root")?,
                p(1, "pin_dir")?,
                a.raw(2, "rel_path")?,
            ),
            Frame::Json,
        ),
        "compute_review_content_manifest_plan_stage_from_pin" => {
            let protected = tri!(frozenset_of(a.raw(2, "protected")?));
            frame(
                crate::fingerprint_from_pin::compute_review_content_manifest_plan_stage_from_pin(
                    &git,
                    p(0, "repo_root")?,
                    p(1, "pin_dir")?,
                    &protected,
                ),
                |m| Frame::Json(Value::Array(m)),
            )
        }
        "compute_review_content_id_plan_stage_from_pin" => {
            let class = crate::fingerprint_git::PlanClassification {
                protected: tri!(frozenset_of(a.raw(6, "protected")?)),
                excluded_paths: tri!(PyDict::of(a.raw(7, "excluded_paths")?)),
                excluded_prefixes: tri!(PyDict::of(a.raw(8, "excluded_prefixes")?)),
            };
            frame(
                crate::fingerprint_from_pin::compute_review_content_id_plan_stage_from_pin(
                    &git,
                    p(0, "repo_root")?,
                    p(1, "pin_dir")?,
                    a.raw(2, "base")?,
                    a.raw(3, "work_item_type")?,
                    a.raw(4, "work_item_id")?,
                    a.raw(5, "plan_revision")?,
                    &class,
                ),
                |(digest, projection)| Frame::Json(Value::Array(vec![digest.into(), projection])),
            )
        }
        "_read_stage_baseline_checked" => frame(
            fc::read_stage_baseline_checked(
                &git,
                p(0, "repo_root")?,
                a.string(1, "work_item_id")?,
                a.string(2, "role")?,
            ),
            |b| Frame::Json(baseline_value(Some(b))),
        ),
        "read_stage_baseline" => frame(
            fc::read_stage_baseline(
                &git,
                p(0, "repo_root")?,
                a.raw(1, "work_item_id")?,
                a.string(2, "role")?,
            ),
            |b| Frame::Json(baseline_value(b)),
        ),
        "_plan_pin_diff" => frame(
            fc::plan_pin_diff(&git, p(0, "old_pin_dir")?, p(1, "new_pin_dir")?),
            Frame::Bytes,
        ),
        "_implementation_diff" => {
            let old_sets = tri!(sets_arg(&a, 2, "old_sets")?);
            let new_sets = tri!(sets_arg(&a, 3, "new_sets")?);
            frame(
                fc::implementation_diff(
                    &git,
                    p(0, "repo_root")?,
                    a.string(1, "old_head")?,
                    &old_sets,
                    &new_sets,
                ),
                Frame::Bytes,
            )
        }
        "_collect_sections" => {
            let stage = a.string(0, "stage")?;
            let roles = match stage {
                "plan" => ["LOCAL_MODEL_PLAN_REVIEW", "MANUAL_EXTERNAL_PLAN_REVIEW"],
                "implementation" => [
                    "LOCAL_MODEL_IMPLEMENTATION_REVIEW",
                    "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
                ],
                _ => return bad("_collect_sections: stage must be plan or implementation"),
            };
            let Value::Object(specs) = a.raw(1, "specs")? else {
                return bad("_collect_sections: specs must be an object");
            };
            let mut built = [
                builder(specs.get(roles[0]), roles[0])?,
                builder(specs.get(roles[1]), roles[1])?,
            ]
            .into_iter();
            let (mut b0, mut b1) = (built.next(), built.next());
            let mut first = || b0.take().expect("called once");
            let mut second = || b1.take().expect("called once");
            let mut warn = std::io::stderr();
            frame(
                fc::collect_sections(roles, &mut [&mut first, &mut second], &mut warn),
                |sections| {
                    Frame::Json(Value::Array(
                        sections
                            .into_iter()
                            .map(|(role, section)| {
                                let shown = match section {
                                    ChangesSection::Unavailable(reason) => Value::String(reason),
                                    ChangesSection::Basis { diff, .. } => {
                                        let mut basis = specs[&role]["basis"].clone();
                                        basis["diff"] = Value::String(latin1(&diff));
                                        basis
                                    }
                                };
                                Value::Array(vec![Value::String(role), shown])
                            })
                            .collect(),
                    ))
                },
            )
        }
        "_plan_stage_changes" => opt_bytes(fc::plan_stage_changes(
            &git,
            p(0, "repo_root")?,
            a.string(1, "work_item_id")?,
            p(2, "out_path")?,
            p(3, "outgoing_bundle_dir")?,
            p(4, "outgoing_pin_dir")?,
            p(5, "staging_pin_dir")?,
            &mut std::io::stderr(),
        )),
        "_implementation_stage_changes" => opt_bytes(fc::implementation_stage_changes(
            &git,
            p(0, "repo_root")?,
            a.string(1, "work_item_id")?,
            p(2, "out_path")?,
            p(3, "outgoing_bundle_dir")?,
            &mut std::io::stderr(),
        )),
        "write_changes_since_review" => frame(
            fc::write_changes_since_review(
                &git,
                p(0, "repo_root")?,
                a.string(1, "work_item_id")?,
                a.raw(2, "stage")?,
                p(3, "out_path")?,
                fc::ChangesDirs {
                    outgoing_bundle_dir: opt_path(&a, 4, "outgoing_bundle_dir")?,
                    outgoing_pin_dir: opt_path(&a, 5, "outgoing_pin_dir")?,
                    staging_pin_dir: opt_path(&a, 6, "staging_pin_dir")?,
                },
                &mut std::io::stderr(),
            ),
            |b| Frame::Json(Value::Bool(b)),
        ),
        _ => return Ok(None),
    };
    Ok(Some(f))
}
