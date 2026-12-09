//! The parity-harness operations of the `workflow_fingerprint` pure layer
//! (`fingerprint.<function>` ops of `workflow-core-parity-shim`, step 2a). Each op
//! takes the JSON `args`/`kwargs` of a function case, calls the ported function and
//! answers a harness frame: `#json`, `#str`, `#bytes` or `#exception`.
//!
//! Bytes arguments and results travel as Latin-1 strings (one character per byte),
//! as the Python wrappers in `rust/parity/adapters/parity_wrappers.py` encode them.

use serde_json::{json, Map, Value};

use crate::errors::WorkflowError;
use crate::feedback::{self, OptionalFinding};
use crate::fingerprint::{self as fp, BundleFile, ChangesSection, ManifestFields};
use crate::json::{compact_sorted_bytes, JsonError};

/// One harness frame: `#<tag>\n<payload>`.
pub struct Frame {
    pub tag: &'static str,
    pub payload: Vec<u8>,
}

/// The exception frame text of a refusal of the harness's JSON reader or writer: Python's class
/// name where one exists (`ValueError` for an integer past CPython's digit limit), else
/// `JsonError`.
pub fn json_error_frame_text(err: &JsonError) -> String {
    let class = match err {
        JsonError::IntegerTooLarge(_) | JsonError::IntegerTooLargeToWrite => "ValueError",
        _ => "JsonError",
    };
    format!("{class}: {err}")
}

/// The `#json` frame of `v`. A value the compact writer refuses (nested deeper than 127 levels,
/// `NestingTooDeep`, D-008; an integer past the digit limit) is answered as the writer's
/// exception frame (`JsonError: the state nests deeper than 127 levels, refused`), never a panic.
pub fn json_frame_or_refusal(v: &Value) -> Frame {
    match compact_sorted_bytes(v) {
        Ok(payload) => Frame {
            tag: "json",
            payload,
        },
        Err(e) => Frame {
            tag: "exception",
            payload: json_error_frame_text(&e).into_bytes(),
        },
    }
}

fn json_frame(v: &Value) -> Frame {
    json_frame_or_refusal(v)
}

fn str_frame(s: impl Into<String>) -> Frame {
    Frame {
        tag: "str",
        payload: s.into().into_bytes(),
    }
}

fn opt_str_frame(s: Option<String>) -> Frame {
    s.map_or_else(|| json_frame(&Value::Null), str_frame)
}

fn bytes_frame(b: Vec<u8>) -> Frame {
    Frame {
        tag: "bytes",
        payload: b,
    }
}

/// Anything that went wrong before a Workflow answer: a malformed request.
pub type BadArgs = String;

struct Call<'a> {
    args: &'a [Value],
    kwargs: &'a Map<String, Value>,
}

impl<'a> Call<'a> {
    fn get(&self, index: Option<usize>, name: &str) -> Option<&'a Value> {
        self.kwargs
            .get(name)
            .or_else(|| index.and_then(|i| self.args.get(i)))
    }

    fn value(&self, index: Option<usize>, name: &str) -> Result<&'a Value, BadArgs> {
        self.get(index, name)
            .ok_or_else(|| format!("missing argument {name}"))
    }

    fn string(&self, index: Option<usize>, name: &str) -> Result<&'a str, BadArgs> {
        self.value(index, name)?
            .as_str()
            .ok_or_else(|| format!("argument {name} must be a string"))
    }

    fn opt_string(&self, index: Option<usize>, name: &str) -> Result<Option<&'a str>, BadArgs> {
        match self.get(index, name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s)),
            Some(_) => Err(format!("argument {name} must be a string or null")),
        }
    }

    fn flag(&self, index: Option<usize>, name: &str) -> Result<bool, BadArgs> {
        match self.get(index, name) {
            None => Ok(false),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(format!("argument {name} must be a boolean")),
        }
    }

    fn keys(&self, index: Option<usize>, name: &str) -> Result<Vec<&'a str>, BadArgs> {
        match self.value(index, name)? {
            Value::Object(o) => Ok(o.keys().map(String::as_str).collect()),
            Value::Array(a) => a
                .iter()
                .map(|v| {
                    v.as_str()
                        .ok_or_else(|| format!("{name} holds a non-string"))
                })
                .collect(),
            _ => Err(format!("argument {name} must be a list or an object")),
        }
    }

    fn pairs(&self, name: &str) -> Result<Vec<(String, String)>, BadArgs> {
        match self.value(None, name)? {
            Value::Object(o) => o
                .iter()
                .map(|(k, v)| {
                    v.as_str()
                        .map(|v| (k.clone(), v.to_string()))
                        .ok_or_else(|| format!("{name} holds a non-string value"))
                })
                .collect(),
            _ => Err(format!("argument {name} must be an object")),
        }
    }

    fn bytes(&self, index: Option<usize>, name: &str) -> Result<Vec<u8>, BadArgs> {
        latin1(self.string(index, name)?)
    }
}

fn latin1(s: &str) -> Result<Vec<u8>, BadArgs> {
    s.chars()
        .map(|c| {
            u8::try_from(c as u32)
                .map_err(|_| "a bytes argument holds a character above U+00FF".to_string())
        })
        .collect()
}

fn from_latin1(b: &[u8]) -> String {
    b.iter().map(|&x| x as char).collect()
}

fn outcome<T>(r: Result<T, WorkflowError>, ok: impl FnOnce(T) -> Frame) -> Frame {
    match r {
        Ok(v) => ok(v),
        Err(e) => Frame {
            tag: "exception",
            payload: e.frame_text().into_bytes(),
        },
    }
}

/// The frame `py_call.py` writes for `[digest, entries]`: `json.dumps(result, sort_keys=True,
/// ensure_ascii=False, separators=(",", ":")).encode("utf-8")`. A key that holds a lone surrogate
/// (an entry name that is not UTF-8) makes the encode raise, so the frame is that
/// `UnicodeEncodeError`, naming the code-point position of the first run of surrogates in the text.
fn bundle_id_frame((digest, entries): (String, fp::BundleEntries)) -> Frame {
    let text_keys: Option<Map<String, Value>> = entries
        .iter()
        .map(|(k, v)| k.as_text().map(|t| (t, v.clone())))
        .collect();
    if let Some(map) = text_keys {
        return json_frame(&json!([digest, map]));
    }
    let compact = |v: &Value| -> Vec<u32> {
        let bytes = compact_sorted_bytes(v).expect("a bundle entry holds only strings");
        String::from_utf8(bytes)
            .expect("the compact writer writes UTF-8")
            .chars()
            .map(u32::from)
            .collect()
    };
    let mut text: Vec<u32> = "[".chars().map(u32::from).collect();
    text.extend(compact(&Value::String(digest)));
    text.extend(",{".chars().map(u32::from));
    for (i, (key, entry)) in entries.iter().enumerate() {
        if i > 0 {
            text.push(u32::from(','));
        }
        text.push(u32::from('"'));
        for &u in key.code_points() {
            match char::from_u32(u) {
                Some(ch) => {
                    let quoted = compact(&Value::String(ch.to_string()));
                    text.extend(&quoted[1..quoted.len() - 1]);
                }
                None => text.push(u),
            }
        }
        text.extend("\":".chars().map(u32::from));
        text.extend(compact(entry));
    }
    text.extend("}]".chars().map(u32::from));
    let surrogate = |u: &u32| (0xd800..=0xdfff).contains(u);
    let start = text
        .iter()
        .position(surrogate)
        .expect("a key that is not text holds a surrogate");
    let run = text[start..].iter().take_while(|u| surrogate(u)).count();
    let message = if run == 1 {
        format!(
            "'utf-8' codec can't encode character '\\u{:04x}' in position {start}: \
             surrogates not allowed",
            text[start]
        )
    } else {
        format!(
            "'utf-8' codec can't encode characters in position {start}-{}: surrogates not allowed",
            start + run - 1
        )
    };
    Frame {
        tag: "exception",
        payload: format!("UnicodeEncodeError: {message}").into_bytes(),
    }
}

fn null_frame(r: Result<(), WorkflowError>) -> Frame {
    outcome(r, |()| json_frame(&Value::Null))
}

fn optional_finding_value(f: &OptionalFinding) -> Value {
    json!([f.key, f.digest, f.label, f.text])
}

fn manifest_fields(call: &Call) -> Result<ManifestFields, BadArgs> {
    let text = |name: &str| -> Result<Option<String>, BadArgs> {
        Ok(call
            .get(None, name)
            .filter(|v| !v.is_null())
            .map(crate::pyfmt::py_str_value))
    };
    Ok(ManifestFields {
        bundle_id: text("bundle_id")?,
        work_item_id: text("work_item_id")?,
        work_item_type: text("work_item_type")?,
        plan_revision: text("plan_revision")?,
        base_commit: text("base_commit")?,
        reviewed_implementation_head: text("reviewed_implementation_head")?,
        implementation_revision: text("implementation_revision")?,
        worktree_root: text("worktree_root")?,
        generation_head: text("generation_head")?,
    })
}

fn changes_section(v: &Value) -> Result<ChangesSection, BadArgs> {
    if let Some(reason) = v.as_str() {
        return Ok(ChangesSection::Unavailable(reason.to_string()));
    }
    let field = |k: &str| v.get(k).ok_or_else(|| format!("section lacks {k}"));
    let opt = |k: &str| field(k).map(|f| (!f.is_null()).then(|| crate::pyfmt::py_str_value(f)));
    Ok(ChangesSection::Basis {
        previous_id: opt("previous_id")?,
        previous_revision: opt("previous_revision")?,
        extra_lines: field("extra_lines")?
            .as_array()
            .ok_or("extra_lines must be a list")?
            .iter()
            .map(|l| {
                l.as_str()
                    .map(str::to_string)
                    .ok_or("extra_lines holds a non-string")
            })
            .collect::<Result<_, _>>()?,
        findings: field("findings")?
            .as_str()
            .ok_or("findings must be a string")?
            .to_string(),
        diff: latin1(field("diff")?.as_str().ok_or("diff must be a string")?)?,
    })
}

/// The `Mapping[str, str]` an op argument names, as the dict the Rust function takes.
fn dict_of(pairs: &[(String, String)]) -> Result<crate::pyfmt::ops::PyDict, BadArgs> {
    let mut d = crate::pyfmt::ops::PyDict::new();
    for (k, v) in pairs {
        d.insert(&Value::String(k.clone()), Value::String(v.clone()))
            .map_err(|e| e.to_string())?;
    }
    Ok(d)
}

fn pairs_of(call: &Call, name: &str) -> Result<Vec<(String, String)>, BadArgs> {
    call.pairs(name)
}

/// Run the op `fingerprint.<name>`; `Ok(None)` when the name is not one of this layer's ops.
pub fn call(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadArgs> {
    let Some(name) = op.strip_prefix("fingerprint.") else {
        return Ok(None);
    };
    let c = Call { args, kwargs };
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    let frame = match name {
        "unclassified_path_message" => str_frame(fp::unclassified_path_message(
            c.string(a0, "path")?,
            c.opt_string(a1, "work_item_id")?,
            c.opt_string(Some(2), "stage")?.unwrap_or("plan"),
            c.flag(Some(3), "interval")?,
            c.opt_string(Some(4), "declaration")?,
        )),
        // wrapper: `naming_work_item(work_item_id, declaration, raised)`; answers the resulting exception
        "naming_work_item" => {
            let raised = c.value(a2, "raised")?;
            let text = |k: &str| raised.get(k).and_then(Value::as_str).map(str::to_string);
            let exc = match text("class").as_deref() {
                Some("UnclassifiedPathError") => WorkflowError::unclassified_path(
                    text("message").unwrap_or_default(),
                    text("path"),
                    text("stage"),
                ),
                Some(other) => WorkflowError::new(other, text("message").unwrap_or_default()),
                None => return Err("raised lacks class".into()),
            };
            let out = fp::naming_work_item(
                exc,
                c.string(a0, "work_item_id")?,
                c.opt_string(a1, "declaration")?,
            );
            let attr = |n: &str| match out.attr(n) {
                Some(crate::errors::Attr::OptStr(s)) => json!(s),
                _ => Value::Null,
            };
            json_frame(&json!({
                "class": out.class(),
                "message": out.message(),
                "path": attr("path"),
                "stage": attr("stage"),
            }))
        }
        "validate_work_item_id" => {
            null_frame(fp::validate_work_item_id(c.value(a0, "work_item_id")?))
        }
        "validate_work_item_type" => {
            null_frame(fp::validate_work_item_type(c.value(a0, "work_item_type")?))
        }
        "artifacts_path_for_work_item" => outcome(
            fp::artifacts_path_for_work_item(c.string(a0, "work_item_id")?),
            str_frame,
        ),
        "resolve_plan_review_inputs_dir" => outcome(
            fp::resolve_plan_review_inputs_dir(c.string(a1, "work_item_id")?),
            str_frame,
        ),
        "plan_stage_staging_paths" => outcome(
            fp::plan_stage_staging_paths(
                c.string(a0, "repo_root")?,
                c.string(a1, "work_item_id")?,
                c.value(a2, "token")?,
            ),
            |m| json_frame(&json!(m)),
        ),
        "_pin_dir_for_work_item" => str_frame(fp::pin_dir_for_work_item(
            c.string(a0, "repo_root")?,
            c.string(a1, "work_item_id")?,
        )),
        "_stage_baseline_root" => str_frame(fp::stage_baseline_root(
            c.string(a0, "repo_root")?,
            c.string(a1, "work_item_id")?,
        )),
        "_stage_baseline_role_dir" => outcome(
            fp::stage_baseline_role_dir(
                c.string(a0, "repo_root")?,
                c.string(a1, "work_item_id")?,
                c.string(a2, "role")?,
            ),
            str_frame,
        ),
        "_stage_baseline_known_to_state" => outcome(
            fp::stage_baseline_known_to_state(
                c.value(a0, "work_item")?,
                c.string(a1, "stage")?,
                c.value(a2, "record")?,
            ),
            |b| json_frame(&json!(b)),
        ),
        "classify_path" => outcome(
            fp::classify_path(
                c.string(a0, "path")?,
                &c.keys(a1, "protected")?,
                &c.keys(a2, "excluded_paths")?,
                &c.keys(Some(3), "excluded_prefixes")?,
            ),
            str_frame,
        ),
        "classify_path_implementation_stage" => outcome(
            fp::classify_path_implementation_stage(
                c.string(a0, "path")?,
                &c.keys(a1, "protected_paths")?,
                &c.keys(a2, "protected_prefixes")?,
                &c.keys(Some(3), "excluded_paths")?,
                &c.keys(Some(4), "excluded_prefixes")?,
            ),
            str_frame,
        ),
        "_validate_repo_relative_path_grammar" => {
            null_frame(fp::validate_repo_relative_path_grammar(
                c.string(a0, "field_name")?,
                c.string(a1, "value")?,
            ))
        }
        "_validate_exclusion_prefixes" => {
            null_frame(fp::validate_exclusion_prefixes(c.keys(a0, "prefixes")?))
        }
        "_owner_executable" => match c.value(a0, "st_mode")?.as_i64() {
            Some(mode) => json_frame(&json!(fp::owner_executable(mode))),
            None => Frame {
                tag: "exception",
                payload: b"OverflowError: st_mode outside the 64-bit range".to_vec(),
            },
        },
        "_canonical_json" => match fp::canonical_json(c.value(a0, "obj")?) {
            Ok(bytes) => bytes_frame(bytes),
            Err(e) => Frame {
                tag: "exception",
                payload: format!("JsonError: {e}").into_bytes(),
            },
        },
        "render_manifest_md" => str_frame(fp::render_manifest_md(
            c.string(None, "review_content_id")?,
            &c.keys(None, "protected")?
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>(),
            &pairs_of(&c, "excluded_paths")?,
            &pairs_of(&c, "excluded_prefixes")?,
            &manifest_fields(&c)?,
        )),
        "render_manifest_md_implementation_stage" => outcome(
            fp::render_manifest_md_implementation_stage(
                c.string(None, "review_content_id")?,
                &dict_of(&pairs_of(&c, "protected_paths")?)?,
                &dict_of(&pairs_of(&c, "protected_prefixes")?)?,
                &dict_of(&pairs_of(&c, "excluded_paths")?)?,
                &dict_of(&pairs_of(&c, "excluded_prefixes")?)?,
                &manifest_fields(&c)?,
            ),
            str_frame,
        ),
        // bytes helpers (wrappers pass Latin-1 strings)
        "_split_lines_preserve_trailing" => {
            let bytes = c.bytes(a0, "content")?;
            let (lines, trailing) = fp::split_lines_preserve_trailing(&bytes);
            json_frame(&json!([
                lines.iter().map(|l| from_latin1(l)).collect::<Vec<_>>(),
                trailing
            ]))
        }
        "_join_lines_preserve_trailing" => {
            let lines: Vec<Vec<u8>> = c
                .value(a0, "lines")?
                .as_array()
                .ok_or("lines must be a list")?
                .iter()
                .map(|l| latin1(l.as_str().unwrap_or_default()))
                .collect::<Result<_, _>>()?;
            let refs: Vec<&[u8]> = lines.iter().map(Vec::as_slice).collect();
            bytes_frame(fp::join_lines_preserve_trailing(
                &refs,
                c.flag(a1, "had_trailing_nl")?,
            ))
        }
        "_normalize_changed_files_header" => outcome(
            fp::normalize_changed_files_header(&c.bytes(a0, "content")?),
            bytes_frame,
        ),
        "_strip_manifest_self_reference" => outcome(
            fp::strip_manifest_self_reference(&c.bytes(a0, "content")?),
            bytes_frame,
        ),
        "_reject_foreign_bundle_id_field" => null_frame(fp::reject_foreign_bundle_id_field(
            c.string(a0, "rel")?,
            &c.bytes(a1, "content")?,
        )),
        // wrapper: `compute_bundle_id_files(files, manifest_content_override=None)`
        "compute_bundle_id_files" => {
            let files: Vec<BundleFile> = c
                .value(a0, "files")?
                .as_array()
                .ok_or("files must be a list")?
                .iter()
                .map(|f| {
                    Ok(BundleFile {
                        rel: f
                            .get("rel")
                            .and_then(Value::as_str)
                            .ok_or("file lacks rel")?
                            .to_string(),
                        executable: f
                            .get("executable")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        content: latin1(
                            f.get("content")
                                .and_then(Value::as_str)
                                .ok_or("file lacks content")?,
                        )?,
                    })
                })
                .collect::<Result<_, BadArgs>>()?;
            let over = c
                .opt_string(a1, "manifest_content_override")?
                .map(latin1)
                .transpose()?;
            outcome(
                fp::bundle_id_from_files(&files, over.as_deref()),
                bundle_id_frame,
            )
        }
        "_render_section" => str_frame(from_latin1(&fp::render_section(
            c.string(a0, "role")?,
            &changes_section(c.value(a1, "section")?)?,
        ))),
        "_render_changes_since_review" => {
            let sections = c
                .value(None, "sections")?
                .as_array()
                .ok_or("sections must be a list")?
                .iter()
                .map(|s| {
                    let role = s
                        .get(0)
                        .and_then(Value::as_str)
                        .ok_or("section lacks a role")?;
                    Ok((
                        role.to_string(),
                        changes_section(s.get(1).ok_or("section lacks a body")?)?,
                    ))
                })
                .collect::<Result<Vec<_>, BadArgs>>()?;
            let revision = c
                .get(None, "current_revision")
                .filter(|v| !v.is_null())
                .map(crate::pyfmt::py_str_value);
            str_frame(from_latin1(&fp::render_changes_since_review(
                c.string(None, "work_item_id")?,
                c.string(None, "stage")?,
                c.string(None, "current_id")?,
                revision.as_deref(),
                &sections,
            )))
        }
        // the feedback parsers
        "parse_review_feedback_binding_fields" => {
            let f = feedback::parse_review_feedback_binding_fields(c.string(a0, "content")?);
            json_frame(&json!({
                "status": f.status,
                "reviewed_bundle_id": f.reviewed_bundle_id,
                "reviewed_base_commit": f.reviewed_base_commit,
                "work_item": f.work_item,
            }))
        }
        "feedback_header_block" => {
            str_frame(feedback::feedback_header_block(c.string(a0, "content")?))
        }
        "parse_feedback_review_content_id" => opt_str_frame(
            feedback::parse_feedback_review_content_id(c.string(a0, "content")?),
        ),
        "parse_feedback_reviewer_model" => opt_str_frame(feedback::parse_feedback_reviewer_model(
            c.string(a0, "content")?,
        )),
        "parse_review_scope" => {
            opt_str_frame(feedback::parse_review_scope(c.string(a0, "content")?))
        }
        "parse_review_feedback_header" => {
            let map: Map<String, Value> =
                feedback::parse_review_feedback_header(c.string(a0, "content")?)
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), json!(v)))
                    .collect();
            json_frame(&Value::Object(map))
        }
        "parse_optional_findings" => json_frame(&Value::Array(
            feedback::parse_optional_findings(c.string(a0, "content")?)
                .iter()
                .map(optional_finding_value)
                .collect(),
        )),
        "_optional_finding_label" => opt_str_frame(feedback::optional_finding_label(
            c.string(a0, "first_line")?,
        )),
        "_is_placeholder" => json_frame(&json!(feedback::is_placeholder(c.string(a0, "text")?))),
        "_section_has_finding" => json_frame(&json!(feedback::section_has_finding(
            c.string(a0, "content")?,
            c.string(a1, "heading")?
        ))),
        "assert_verdict_well_formed" => null_frame(feedback::assert_verdict_well_formed(
            c.string(a0, "content")?,
        )),
        "assert_manual_feedback_names_work_item" => {
            null_frame(feedback::assert_manual_feedback_names_work_item(
                c.string(a0, "content")?,
                c.string(None, "work_item_id")?,
            ))
        }
        "assert_feedback_matches_bundle" => null_frame(feedback::assert_feedback_matches_bundle(
            c.value(a0, "feedback_fields")?,
            c.string(None, "bundle_id")?,
            c.string(None, "base_commit")?,
            c.string(None, "work_item_id")?,
        )),
        "assert_feedback_not_owned_by_other_work_item" => {
            null_frame(feedback::assert_feedback_not_owned_by_other_work_item(
                c.opt_string(a0, "existing_content")?,
                c.string(None, "work_item_id")?,
                c.get(None, "state").filter(|v| !v.is_null()),
            ))
        }
        _ => match io_call(name, &c)? {
            Some(frame) => frame,
            None => return Err(format!("unknown op {op}")),
        },
    };
    Ok(Some(frame))
}

fn path_frame(r: Result<std::path::PathBuf, WorkflowError>) -> Frame {
    outcome(r, |p| str_frame(crate::pyfmt::os::path_text(&p)))
}

/// The `fingerprint_io` ops (step 2b-i): the arguments of the Python wrappers in
/// `rust/parity/adapters/parity_wrappers.py` (`fp_*`), `repo_root` and directories as paths
/// relative to the case's working directory.
fn io_call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    use crate::fingerprint_io as io;
    use std::path::Path;
    let (a0, a1) = (Some(0), Some(1));
    let root = || -> Result<&Path, BadArgs> { Ok(Path::new(c.string(a0, "repo_root")?)) };
    // A non-string work item id fails in the function's first step, whichever function it is.
    macro_rules! with_id {
        ($id:ident, $body:expr) => {{
            let v = c.value(a1, "work_item_id")?;
            match v.as_str() {
                Some($id) => $body,
                None => null_frame(fp::validate_work_item_id(v)),
            }
        }};
    }
    let frame = match name {
        // wrapper: creates the directories (the input tree cannot hold empty ones), then runs the named op
        "after_mkdir" => {
            let dirs = c.keys(a0, "dirs")?;
            for dir in dirs {
                std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {dir}: {e}"))?;
            }
            let inner = c.string(a1, "func")?;
            let inner_args = c
                .value(Some(2), "args")?
                .as_array()
                .ok_or("argument args must be a list")?;
            return call(&format!("fingerprint.{inner}"), inner_args, c.kwargs);
        }
        // wrapper: creates the named pipes (git cannot hold one), then runs the named op
        "after_mkfifo" => {
            for fifo in c.keys(a0, "fifos")? {
                if let Some(parent) = std::path::Path::new(fifo).parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("cannot create {parent:?}: {e}"))?;
                }
                let status = std::process::Command::new("mkfifo")
                    .arg(fifo)
                    .status()
                    .map_err(|e| format!("cannot run mkfifo: {e}"))?;
                if !status.success() {
                    return Err(format!("mkfifo {fifo} failed"));
                }
            }
            let inner = c.string(a1, "func")?;
            let inner_args = c
                .value(Some(2), "args")?
                .as_array()
                .ok_or("argument args must be a list")?;
            let frame = call(&format!("fingerprint.{inner}"), inner_args, c.kwargs);
            // the harness reads every file it snapshots: a pipe would block it
            for fifo in c.keys(a0, "fifos")? {
                // unlink only a pipe: the function may have replaced it (a directory stays)
                use std::os::unix::fs::FileTypeExt;
                if std::fs::symlink_metadata(fifo).is_ok_and(|m| m.file_type().is_fifo()) {
                    let _ = std::fs::remove_file(fifo);
                }
            }
            return frame;
        }
        "literal_pathspec_env" => {
            let extra = c
                .value(a0, "extra")?
                .as_object()
                .ok_or("argument extra must be an object")?;
            for (key, value) in extra {
                let text = value.as_str().ok_or("extra holds a non-string")?;
                std::env::set_var(key, text);
            }
            let env = io::literal_pathspec_env();
            let mut keys: Vec<String> = env
                .iter()
                .map(|(k, _)| k.to_string_lossy().into_owned())
                .collect();
            keys.sort();
            let mut shown = Map::new();
            for key in extra.keys() {
                let value = env
                    .iter()
                    .find(|(k, _)| k.to_string_lossy() == key.as_str())
                    .map(|(_, v)| json!(v.to_string_lossy()));
                shown.insert(key.clone(), value.unwrap_or(Value::Null));
            }
            json_frame(&json!({"keys": keys, "extra": shown}))
        }
        "_validate_repo_relative_file" => path_frame(io::validate_repo_relative_file(
            root()?,
            c.string(a1, "field_name")?,
            c.string(Some(2), "value")?,
        )),
        "resolve_bundle_dir" => {
            let stage = match c.get(None, "stage") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.as_str()),
                Some(other) => {
                    // `stage not in frozenset(...)`: an unhashable stage is a TypeError, any other value is refused.
                    let v = c.value(a1, "work_item_id")?;
                    if let Err(e) = fp::validate_work_item_id(v) {
                        return Ok(Some(outcome(Err::<(), _>(e), |()| {
                            json_frame(&Value::Null)
                        })));
                    }
                    let e = match other {
                        Value::Array(_) | Value::Object(_) => WorkflowError::builtin(
                            "TypeError",
                            format!(
                                "cannot use '{0}' as a set element (unhashable type: '{0}')",
                                crate::pyfmt::py_type_name(other)
                            ),
                        ),
                        _ => io::unknown_bundle_stage(other),
                    };
                    return Ok(Some(outcome(Err::<(), _>(e), |()| {
                        json_frame(&Value::Null)
                    })));
                }
            };
            with_id!(id, path_frame(io::resolve_bundle_dir(root()?, id, stage)))
        }
        "_load_feedback_layout_work_items" => {
            outcome(io::load_feedback_layout_work_items(root()?), |m| {
                json_frame(&m.map_or(Value::Null, Value::Object))
            })
        }
        "resolve_feedback_layout" => with_id!(
            id,
            outcome(io::resolve_feedback_layout(root()?, id), str_frame)
        ),
        "resolve_feedback_dir" => {
            with_id!(id, path_frame(io::resolve_feedback_dir(root()?, id)))
        }
        "ensure_feedback_dir" => {
            with_id!(id, path_frame(io::ensure_feedback_dir(root()?, id)))
        }
        "resolve_feedback_path_contract" => with_id!(
            id,
            outcome(io::resolve_feedback_path_contract(root()?, id), |v| {
                json_frame(&v)
            })
        ),
        "resolve_functional_review_consumed_marker_path" => with_id!(
            id,
            path_frame(io::resolve_functional_review_consumed_marker_path(
                root()?,
                id
            ))
        ),
        "_snapshot_directory_file_hashes" => outcome(
            io::snapshot_directory_file_hashes(Path::new(c.string(a0, "directory")?)),
            |m| {
                let shown: std::collections::BTreeMap<String, String> = m
                    .into_iter()
                    .map(|(k, v)| {
                        (
                            crate::pyfmt::os::path_text(&crate::pyfmt::os::units_path(&k)),
                            v,
                        )
                    })
                    .collect();
                json_frame(&json!(shown))
            },
        ),
        "verify_relocation_file_set_complete" => {
            let source: crate::fingerprint_io::Snapshot = c
                .value(a0, "source_snapshot")?
                .as_object()
                .ok_or("argument source_snapshot must be an object")?
                .iter()
                .map(|(k, v)| {
                    v.as_str()
                        .map(|v| (k.chars().map(|c| c as u32).collect(), v.to_owned()))
                        .ok_or("source_snapshot holds a non-string value")
                })
                .collect::<Result<_, _>>()?;
            null_frame(io::verify_relocation_file_set_complete(
                &source,
                Path::new(c.string(a1, "dest_dir")?),
            ))
        }
        "relocate_flat_bundle_to_scoped_layout" => with_id!(
            id,
            null_frame(io::relocate_flat_bundle_to_scoped_layout(root()?, id))
        ),
        "resolve_rejected_marker_path" => {
            with_id!(
                id,
                path_frame(io::resolve_rejected_marker_path(root()?, id))
            )
        }
        "assert_bundle_not_rejected" => {
            with_id!(id, null_frame(io::assert_bundle_not_rejected(root()?, id)))
        }
        // wrapper: `uuid.uuid4().hex` is the counter 1, 2, ... (D-005); answers `str(quarantine)`
        "withdraw_bundle" => {
            let reason = c.string(Some(2), "reason")?;
            with_id!(
                id,
                path_frame(io::withdraw_bundle(
                    root()?,
                    id,
                    reason,
                    &crate::ids::SequenceIds::new()
                ))
            )
        }
        "clear_rejected_marker_if_present" => with_id!(
            id,
            null_frame(io::clear_rejected_marker_if_present(root()?, id))
        ),
        _ => return manifest_call(name, c),
    };
    Ok(Some(frame))
}

/// The `fingerprint_manifest` ops (step 2b-iii): the arguments of the Python wrappers `fp_*` in
/// `rust/parity/adapters/parity_wrappers.py`; paths are relative to the case's working directory.
fn manifest_call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    use crate::fingerprint_manifest as m;
    use std::path::Path;
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    let path = |index: Option<usize>, arg: &str| -> Result<&Path, BadArgs> {
        Ok(Path::new(c.string(index, arg)?))
    };
    let pairs = |p: Vec<(String, String)>| {
        Value::Object(p.into_iter().map(|(k, v)| (k, Value::String(v))).collect())
    };
    let frame = match name {
        "read_manifest_generation_metadata" => outcome(
            m::read_manifest_generation_metadata(path(a0, "manifest_path")?),
            |f| {
                json_frame(&Value::Object(
                    f.into_iter()
                        .map(|(k, v)| (k.to_owned(), Value::String(v)))
                        .collect(),
                ))
            },
        ),
        "assert_stage_completeness" => null_frame(m::assert_stage_completeness(
            path(a0, "bundle_dir")?,
            c.value(a1, "stage")?,
            c.get(a2, "plan_revision"),
            c.get(Some(3), "implementation_revision"),
        )),
        "assert_test_results_consistent_with_plan_review_request" => {
            null_frame(m::assert_test_results_consistent_with_plan_review_request(
                path(a0, "bundle_dir")?,
                c.value(a1, "plan_revision")?,
                c.value(a2, "generation_head")?,
            ))
        }
        // wrapper: the override travels as a Latin-1 string; answers `[digest, entries]`
        "compute_bundle_id" => {
            let over = c
                .opt_string(a1, "manifest_content_override")?
                .map(latin1)
                .transpose()?;
            outcome(
                m::compute_bundle_id(path(a0, "bundle_dir")?, over.as_deref()),
                bundle_id_frame,
            )
        }
        "_read_manifest_binding_fields" => outcome(
            m::read_manifest_binding_fields(path(a0, "manifest_path")?),
            |(id, base)| json_frame(&json!({"work_item_id": id, "base_commit": base})),
        ),
        "_assert_manifest_binding_agrees" => null_frame(m::assert_manifest_binding_agrees(
            path(a0, "manifest_path")?,
            c.value(a1, "work_item_id")?,
            c.value(a2, "base_commit")?,
        )),
        "read_manifest_identifiers" => outcome(
            m::read_manifest_identifiers(path(a0, "manifest_path")?),
            |p| json_frame(&pairs(p)),
        ),
        "read_plan_stage_manifest_fields" => outcome(
            m::read_plan_stage_manifest_fields(path(a0, "manifest_path")?),
            |v| json_frame(&v),
        ),
        "read_plan_stage_manifest_base_commit" => outcome(
            m::read_plan_stage_manifest_base_commit(path(a0, "manifest_path")?),
            opt_str_frame,
        ),
        // wrapper: the frozenset is answered as a sorted list (its order follows the hash seed)
        "read_plan_stage_manifest_protected_paths" => outcome(
            m::read_plan_stage_manifest_protected_paths(path(a0, "manifest_path")?),
            |p| {
                json_frame(&p.map_or(Value::Null, |mut v| {
                    v.sort();
                    json!(v)
                }))
            },
        ),
        // wrapper: scratch directories go under `tmp_root` (created, removed again), named
        // `tmp00000001`, `tmp00000002`, ... (D-005)
        "compute_archived_bundle_id" => {
            let root = std::path::PathBuf::from(c.string(a1, "tmp_root")?);
            std::fs::create_dir_all(&root).map_err(|e| format!("cannot create tmp_root: {e}"))?;
            let abs = crate::temp::py_abspath(&root).map_err(|e| e.to_string())?;
            let temp = crate::temp::FixedRootTemp::new(abs);
            let frame = outcome(
                m::compute_archived_bundle_id(path(a0, "archive_path")?, &temp),
                str_frame,
            );
            let _ = std::fs::remove_dir(&root);
            frame
        }
        "assert_review_request_states_review_content_id" => {
            null_frame(m::assert_review_request_states_review_content_id(
                path(a0, "bundle_dir")?,
                c.value(a1, "review_content_id")?,
            ))
        }
        _ => return staging_call(name, c),
    };
    Ok(Some(frame))
}

/// The `classification` argument of `record_stage_baseline`: JSON, where `{"__pydict__": [[key,
/// value], ...]}` stands for a `dict` whose keys are not all `str` (the wrapper builds it).
fn cls_of(v: &Value) -> Result<crate::fingerprint_staging::Cls, BadArgs> {
    use crate::fingerprint_staging::Cls;
    Ok(match v {
        Value::Array(items) => Cls::List(items.iter().map(cls_of).collect::<Result<_, _>>()?),
        Value::Object(o) if o.len() == 1 && o.contains_key("__pydict__") => {
            let pairs = o["__pydict__"]
                .as_array()
                .ok_or("__pydict__ must be a list")?;
            let pairs = pairs
                .iter()
                .map(|p| match p.as_array().map(Vec::as_slice) {
                    Some([k, v]) => Ok((k.clone(), cls_of(v)?)),
                    _ => Err("__pydict__ holds a non-pair".to_owned()),
                })
                .collect::<Result<Vec<_>, BadArgs>>()?;
            Cls::dict(pairs).map_err(|e| e.to_string())?
        }
        Value::Object(o) => Cls::dict(
            o.iter()
                .map(|(k, v)| Ok((Value::String(k.clone()), cls_of(v)?)))
                .collect::<Result<Vec<_>, BadArgs>>()?,
        )
        .map_err(|e| e.to_string())?,
        scalar => Cls::Json(scalar.clone()),
    })
}

/// The `metadata` argument of the plan-stage wrappers: `{"plan_path", "plan_revision",
/// "protected_paths"}` (the wrapper builds the `PlanStageMetadata` from it).
struct StageMetadata {
    plan_path: String,
    plan_revision: Value,
    protected_paths: Vec<String>,
}

impl StageMetadata {
    fn of(call: &Call, index: Option<usize>) -> Result<Self, BadArgs> {
        let m = call
            .value(index, "metadata")?
            .as_object()
            .ok_or("argument metadata must be an object")?;
        Ok(StageMetadata {
            plan_path: m
                .get("plan_path")
                .and_then(Value::as_str)
                .ok_or("metadata.plan_path must be a string")?
                .to_owned(),
            plan_revision: m
                .get("plan_revision")
                .cloned()
                .ok_or("metadata lacks plan_revision")?,
            protected_paths: m
                .get("protected_paths")
                .and_then(Value::as_array)
                .ok_or("metadata.protected_paths must be a list")?
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or("metadata.protected_paths holds a non-string")
                })
                .collect::<Result<_, _>>()?,
        })
    }

    fn fields(&self) -> crate::fingerprint_staging::PlanStageFields<'_> {
        crate::fingerprint_staging::PlanStageFields {
            plan_path: &self.plan_path,
            plan_revision: &self.plan_revision,
            protected_paths: &self.protected_paths,
        }
    }
}

/// The `fingerprint_staging` ops (step 2b-ii): the arguments of the Python wrappers `fp_*` in
/// `rust/parity/adapters/parity_wrappers.py`; paths are relative to the case's working directory.
fn staging_call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    use crate::fingerprint_staging as st;
    use std::path::Path;
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    let path = |index: Option<usize>, arg: &str| -> Result<&Path, BadArgs> {
        Ok(Path::new(c.string(index, arg)?))
    };
    // A non-string work item id fails in the function's first step, whichever function it is.
    macro_rules! with_id {
        ($id:ident, $body:expr) => {{
            let v = c.value(a1, "work_item_id")?;
            match v.as_str() {
                Some($id) => $body,
                None => null_frame(fp::validate_work_item_id(v)),
            }
        }};
    }
    // The token travels as any value: a non-string or malformed one is the id check's then the token's refusal.
    macro_rules! with_token {
        ($id:ident, $token:ident, $body:expr) => {{
            let v = c.value(a1, "work_item_id")?;
            let t = c.value(a2, "token")?;
            match v.as_str() {
                None => null_frame(fp::validate_work_item_id(v)),
                Some($id) => match fp::validate_staging_token($id, t) {
                    Err(e) => null_frame(Err(e)),
                    Ok($token) => $body,
                },
            }
        }};
    }
    let opt_str = |v: Option<&Value>| -> Result<Option<String>, BadArgs> {
        match v {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err("argument must be a string or null".to_owned()),
        }
    };
    let frame = match name {
        "capture_plan_stage_pin" => {
            let meta = StageMetadata::of(c, a2)?;
            let pin_dir = opt_str(c.get(Some(3), "pin_dir"))?;
            path_frame(st::capture_plan_stage_pin(
                path(a0, "repo_root")?,
                c.string(a1, "work_item_id")?,
                &meta.fields(),
                pin_dir.as_deref().map(Path::new),
            ))
        }
        "derive_plan_stage_document" => {
            let meta = StageMetadata::of(c, a2)?;
            null_frame(st::derive_plan_stage_document(
                path(a0, "pin_dir")?,
                path(a1, "bundle_dir")?,
                &meta.fields(),
            ))
        }
        "refresh_files_copy_from_pin" => {
            let meta = StageMetadata::of(c, a2)?;
            null_frame(st::refresh_files_copy_from_pin(
                path(a0, "pin_dir")?,
                path(a1, "bundle_dir")?,
                &meta.fields(),
            ))
        }
        "assert_plan_stage_document_matches_pin" => {
            let meta = StageMetadata::of(c, a2)?;
            null_frame(st::assert_plan_stage_document_matches_pin(
                path(a0, "pin_dir")?,
                path(a1, "bundle_dir")?,
                &meta.fields(),
                path(Some(3), "archive_extracted_root")?,
            ))
        }
        "remove_leftover_plan_stage_staging" => with_id!(
            id,
            outcome(
                st::remove_leftover_plan_stage_staging(path(a0, "repo_root")?, id),
                |names| json_frame(&json!(names))
            )
        ),
        "discard_plan_stage_staging" => with_token!(
            id,
            token,
            null_frame(st::discard_plan_stage_staging(
                path(a0, "repo_root")?,
                id,
                token
            ))
        ),
        "_promote_plan_stage_staging" => with_token!(
            id,
            token,
            null_frame(st::promote_plan_stage_staging(
                path(a0, "repo_root")?,
                id,
                token
            ))
        ),
        "seed_plan_review_inputs" => with_id!(
            id,
            outcome(
                st::seed_plan_review_inputs(path(a0, "repo_root")?, id, path(a2, "bundle_dir")?),
                |sources| json_frame(&Value::Object(
                    sources.into_iter().map(|(k, v)| (k, json!(v))).collect()
                ))
            )
        ),
        // wrapper: `only_state_revision` is an int or None; answers None
        "remove_stage_baseline" => {
            let only = match c.get(Some(3), "only_state_revision") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    crate::pyfmt::conv::PyInt::from_value(v)
                        .ok_or("argument only_state_revision must be an int or null")?,
                ),
            };
            st::remove_stage_baseline(
                path(a0, "repo_root")?,
                c.string(a1, "work_item_id")?,
                c.string(a2, "role")?,
                only.as_ref(),
            );
            json_frame(&Value::Null)
        }
        "_read_stage_baseline_state_revision" => json_frame(
            &st::read_stage_baseline_state_revision(path(a0, "role_dir")?)
                .map_or(Value::Null, |n| n.to_value()),
        ),
        // wrapper: `uuid.uuid4().hex` is the counter 1, 2, ... (D-005); the warning goes to stderr
        "record_stage_baseline" => {
            let arg = |i: usize, n: &str| c.value(Some(i), n);
            let state_revision = crate::pyfmt::conv::PyInt::from_value(arg(12, "state_revision")?)
                .ok_or("argument state_revision must be an int")?;
            let classification = cls_of(arg(9, "classification")?)?;
            let baseline = st::StageBaseline {
                stage: c.string(Some(2), "stage")?,
                role: c.string(Some(3), "role")?,
                verdict: c.string(Some(4), "verdict")?,
                review_content_id: c.string(Some(5), "review_content_id")?,
                bundle_id: c.opt_string(Some(6), "bundle_id")?,
                revision: arg(7, "revision")?,
                reviewed_implementation_head: match c.get(Some(8), "reviewed_implementation_head") {
                    None => &Value::Null,
                    Some(Value::String(s)) => &Value::String(s.clone()),
                    Some(Value::Null) => &Value::Null,
                    Some(_) => {
                        return Err(
                            "argument reviewed_implementation_head must be a string or null".into(),
                        )
                    }
                },
                classification: &classification,
                verdict_text: c.string(Some(10), "verdict_text")?,
                now: c.string(Some(11), "now")?,
                state_revision: &state_revision,
            };
            // A non-string id fails the first step (`validate_work_item_id`): one warning, `False`.
            let id_value = c.value(a1, "work_item_id")?;
            let recorded = match id_value.as_str() {
                Some(id) => st::record_stage_baseline(
                    path(a0, "repo_root")?,
                    id,
                    &baseline,
                    &crate::ids::SequenceIds::new(),
                    &mut std::io::stderr(),
                ),
                None => {
                    if let Err(e) = fp::validate_work_item_id(id_value) {
                        eprintln!(
                            "warning: stage baseline not recorded ({}: {})",
                            e.class(),
                            e.message()
                        );
                    }
                    false
                }
            };
            json_frame(&json!(recorded))
        }
        // a non-string id is refused by `resolve_feedback_dir`, after the `None` shortcut
        "_previous_findings_text" => {
            let previous = c.opt_string(a2, "previous_id")?;
            let id_value = c.value(a1, "work_item_id")?;
            match (id_value.as_str(), previous) {
                (Some(id), previous) => outcome(
                    st::previous_findings_text(path(a0, "repo_root")?, id, previous),
                    str_frame,
                ),
                (None, None) => str_frame(crate::fingerprint_constants::_CHANGES_NOT_AVAILABLE),
                (None, Some(_)) => null_frame(fp::validate_work_item_id(id_value)),
            }
        }
        // wrapper: answers `[[rel, str(entry)], ...]` sorted (the walk order is the file system's)
        "_pin_files" => outcome(st::pin_files(path(a0, "pin_dir")?), |files| {
            let mut pairs: Vec<[String; 2]> = files
                .iter()
                .map(|f| {
                    [
                        crate::pyfmt::os::path_text(&f.rel),
                        crate::pyfmt::os::path_text(&f.source),
                    ]
                })
                .collect();
            pairs.sort();
            json_frame(&json!(pairs))
        }),
        _ => return Ok(None),
    };
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use super::{bundle_id_frame, json_frame_or_refusal};
    use serde_json::{json, Value};

    /// `[digest, entries]` of a scratch bundle holding MANIFEST.md and `names`, framed.
    fn bundle_frame(tag: &str, names: &[&[u8]]) -> (&'static str, String) {
        use std::os::unix::ffi::OsStrExt;
        let d = crate::testdir::TestDir::new(&format!("fpops-{tag}"));
        std::fs::write(d.join("MANIFEST.md"), "m\n").unwrap();
        for name in names {
            let p = d.join(std::ffi::OsStr::from_bytes(name));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x\n").unwrap();
        }
        let frame =
            bundle_id_frame(crate::fingerprint_manifest::compute_bundle_id(&d, None).unwrap());
        (frame.tag, String::from_utf8(frame.payload).unwrap())
    }

    // The texts are py_call.py's: `json.dumps(...).encode("utf-8")` of the same trees in Python.
    #[test]
    fn a_key_holding_a_surrogate_is_py_calls_encode_error() {
        let (tag, text) = bundle_frame("one", &[b"d\xff/f"]);
        assert_eq!(tag, "exception");
        assert_eq!(
            text,
            "UnicodeEncodeError: 'utf-8' codec can't encode character '\\udcff' in position 179: \
             surrogates not allowed"
        );
        // An astral character counts once and the quote's escape twice before the surrogate.
        let (_, text) = bundle_frame("astral-quote", &[b"\xf0\x9f\x98\x80\"\xff"]);
        assert_eq!(
            text,
            "UnicodeEncodeError: 'utf-8' codec can't encode character '\\udcff' in position 181: \
             surrogates not allowed"
        );
        let (_, text) = bundle_frame("run", &[b"a\x80\x81b"]);
        assert_eq!(
            text,
            "UnicodeEncodeError: 'utf-8' codec can't encode characters in position 179-180: \
             surrogates not allowed"
        );
        let (tag, text) = bundle_frame("text", &[b"\\udcff", "\u{e9}".as_bytes()]);
        assert_eq!(tag, "json");
        let entry = r#"{"mode":"100644","sha256":"73cb3858a687a8494ca3323053016282f3dad39d42cf62ca4e79dda2aac7d9ac"}"#;
        assert_eq!(
            text,
            format!(
                "[\"3d76ac77ce8657c32274163ec9fc25bff7d7e679eba7cddd58de862d4774a15e\",\
                 {{\"MANIFEST.md\":{{\"mode\":\"100644\",\"sha256\":\
                 \"01a60e35df88d8b49546cb3f8f4ba4f406870f9b8e1f394c9d48ab73548d748d\"}},\
                 \"\\\\udcff\":{entry},\"\u{e9}\":{entry}}}]"
            )
        );
    }

    fn nested(levels: usize) -> Value {
        (1..levels).fold(json!([]), |v, _| Value::Array(vec![v]))
    }

    #[test]
    fn a_frame_value_past_the_nesting_limit_is_the_writers_refusal() {
        let ok = json_frame_or_refusal(&nested(127));
        assert_eq!(ok.tag, "json");
        assert_eq!(ok.payload.len(), 2 * 127);
        let refused = json_frame_or_refusal(&nested(128));
        assert_eq!(refused.tag, "exception");
        assert_eq!(
            refused.payload,
            b"JsonError: the state nests deeper than 127 levels, refused"
        );
    }
}
